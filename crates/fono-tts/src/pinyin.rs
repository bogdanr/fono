// SPDX-License-Identifier: GPL-3.0-only
//! Pinyin front end for Chinese local voices (feature `tts-local`).
//!
//! Piper's Chinese voices (`zh_CN-*`) are trained on pinyin, not IPA: their
//! `.onnx.json` phoneme map holds initials, finals and tone digits. This
//! module turns Han text into the readings those voices expect, using a
//! downloaded table (see [`PinyinTable`]) so the binary stays independent of
//! the language data, like the espeak dictionaries (ADR 0033).
//!
//! The table format is little-endian and documented in
//! `scripts/gen-pinyin-table.py`; the same table drives a future Kokoro
//! Chinese encoder, so it stores tones rather than model ids.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{bail, Context, Result};

/// One unit of text as the voice sees it: a TONE3 pinyin syllable to split,
/// or a literal token (punctuation, a Latin letter, a space) to emit as-is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    Syllable(String),
    Literal(String),
}

/// A parsed pinyin table: syllables, single-character defaults and the
/// polyphone phrases that differ from those defaults.
#[derive(Debug)]
pub struct PinyinTable {
    /// Read by the reading pass to resolve ids; kept here so loading and
    /// reading share one structure.
    #[allow(dead_code)]
    syllables: Vec<String>,
    /// Read by the reading pass to resolve a character's syllable id.
    #[allow(dead_code)]
    single: HashMap<char, u16>,
    /// Read by the reading pass for polyphone words.
    #[allow(dead_code)]
    phrases: HashMap<String, Vec<u16>>,
    /// Longest phrase, bounding the longest-match search.
    #[allow(dead_code)]
    max_phrase_chars: usize,
}

/// The token a zero-initial syllable emits. The model's map carries it;
/// omitting it would hand the model a bare final.
const ZERO_INITIAL: &str = "Ø";

/// Pinyin initials, longest first so `zh`/`ch`/`sh` win over `z`/`c`/`s`.
const INITIALS: [&str; 23] = [
    "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "r",
    "z", "c", "s", "y", "w",
];

/// Tokens that end a pinyin group and therefore get one PAD after them.
const GROUP_END: [&str; 5] = ["1", "2", "3", "4", "5"];
const GROUP_END_PUNCT: [char; 16] =
    ['，', '。', '！', '？', '、', '：', '；', '—', '…', ',', '.', '!', '?', ':', ';', ' '];

impl PinyinTable {
    /// Parse the on-the-wire table produced by `scripts/gen-pinyin-table.py`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        if r.take(4).context("read table magic")? != b"FZPY" {
            bail!("pinyin table has a bad magic");
        }
        let version = r.u16().context("read table version")?;
        if version != 1 {
            bail!("unsupported pinyin table version {version} (expected 1)");
        }

        let count = r.u16().context("read syllable count")? as usize;
        let mut syllables = Vec::with_capacity(count);
        for _ in 0..count {
            let len = r.u8().context("read syllable length")? as usize;
            let raw = r.take(len).context("read syllable")?;
            syllables.push(String::from_utf8(raw.to_vec()).context("syllable is not UTF-8")?);
        }

        let count = r.u32().context("read single count")? as usize;
        let mut single = HashMap::with_capacity(count);
        for _ in 0..count {
            let cp = r.u32().context("read single codepoint")?;
            let idx = r.u16().context("read single syllable")?;
            let c = char::from_u32(cp).context("single table holds a non-scalar codepoint")?;
            single.insert(c, idx);
        }

        let count = r.u32().context("read phrase count")? as usize;
        let mut phrases = HashMap::with_capacity(count);
        let mut max_phrase_chars = 0;
        for _ in 0..count {
            let len = r.u8().context("read phrase length")? as usize;
            let mut word = String::with_capacity(len);
            for _ in 0..len {
                let cp = r.u32().context("read phrase codepoint")?;
                word.push(char::from_u32(cp).context("phrase holds a non-scalar codepoint")?);
            }
            let mut ids = Vec::with_capacity(len);
            for _ in 0..len {
                ids.push(r.u16().context("read phrase syllable")?);
            }
            max_phrase_chars = max_phrase_chars.max(len);
            phrases.insert(word, ids);
        }

        // Every index must point at a syllable; a bad table would panic later
        // while synthesising, so reject it at load time.
        let in_range = |idx: &u16| (*idx as usize) < syllables.len();
        if let Some(bad) = single.values().find(|idx| !in_range(idx)) {
            bail!("pinyin table maps a character to missing syllable {bad}");
        }
        if let Some(bad) = phrases.values().flatten().find(|idx| !in_range(idx)) {
            bail!("pinyin table maps a phrase to missing syllable {bad}");
        }

        Ok(Self { syllables, single, phrases, max_phrase_chars })
    }

    /// Load and parse a table from disk.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes =
            std::fs::read(path).with_context(|| format!("read pinyin table {}", path.display()))?;
        Self::from_bytes(&bytes).with_context(|| format!("parse pinyin table {}", path.display()))
    }
}

/// A bounds-checked little-endian reader over the table bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(len).context("table offset overflow")?;
        if end > self.bytes.len() {
            bail!("pinyin table is truncated");
        }
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Split a TONE3 syllable (`ni3`, `ai4`) into initial, final and tone.
///
/// A zero-initial syllable yields [`ZERO_INITIAL`]; the model's map carries
/// that token, and omitting it would hand the model a bare final.
pub fn split_syllable(syllable: &str) -> Option<(String, String, u8)> {
    let tone = syllable.chars().next_back()?.to_digit(10)?;
    if !(1..=5).contains(&tone) {
        return None;
    }
    // The tone digit is one ASCII byte.
    let base = &syllable[..syllable.len() - 1];
    if base.is_empty() {
        return None;
    }
    let initial = INITIALS.iter().find(|c| base.starts_with(**c)).copied().unwrap_or("");
    let final_part = &base[initial.len()..];
    // pypinyin emits the model's orthography already (`ju` not `jv`); only the
    // surface forms below need folding, plus any literal `ü`.
    let final_part = match final_part {
        "uen" => "un",
        "iou" => "iu",
        "uei" => "ui",
        other => other,
    };
    if final_part.is_empty() {
        return None;
    }
    let final_str = if final_part.contains('ü') {
        final_part.replace('ü', "v")
    } else {
        final_part.to_string()
    };
    let initial_str = if initial.is_empty() { ZERO_INITIAL } else { initial };
    Some((initial_str.to_string(), final_str, u8::try_from(tone).ok()?))
}

/// Flatten readings into the token strings the voice's map is keyed by.
pub fn expand(readings: &[Reading]) -> Vec<String> {
    let mut out = Vec::with_capacity(readings.len() * 2);
    for reading in readings {
        match reading {
            Reading::Syllable(syllable) => {
                if let Some((initial, final_part, tone)) = split_syllable(syllable) {
                    out.push(initial);
                    out.push(final_part);
                    out.push(tone.to_string());
                } else {
                    tracing::warn!(
                        syllable = %syllable,
                        "pinyin table holds a syllable that is not TONE3; skipping it"
                    );
                }
            }
            Reading::Literal(token) => out.push(token.clone()),
        }
    }
    out
}

/// Whether a token ends a pinyin group, so the caller pads after it.
pub fn is_group_end(token: &str) -> bool {
    if GROUP_END.contains(&token) {
        return true;
    }
    let mut chars = token.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => GROUP_END_PUNCT.contains(&c),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_bytes(
        syllables: &[&str],
        singles: &[(char, u16)],
        phrases: &[(&str, &[u16])],
    ) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"FZPY");
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&(syllables.len() as u16).to_le_bytes());
        for s in syllables {
            b.push(s.len() as u8);
            b.extend_from_slice(s.as_bytes());
        }
        b.extend_from_slice(&(singles.len() as u32).to_le_bytes());
        for (c, i) in singles {
            b.extend_from_slice(&(*c as u32).to_le_bytes());
            b.extend_from_slice(&i.to_le_bytes());
        }
        b.extend_from_slice(&(phrases.len() as u32).to_le_bytes());
        for (p, ids) in phrases {
            let cps: Vec<char> = p.chars().collect();
            b.push(cps.len() as u8);
            for c in &cps {
                b.extend_from_slice(&(*c as u32).to_le_bytes());
            }
            for i in *ids {
                b.extend_from_slice(&i.to_le_bytes());
            }
        }
        b
    }

    const SYLS: &[&str] = &[
        "ni3", "hao3", "ai4", "wen2", "yue4", "liu4", "gun3", "ju1", "qu4", "xue2", "yu2", "jun1",
        "lv4", "er4", "de5", "yin2", "hang2",
    ];

    #[test]
    fn parses_a_fixture_table() {
        let bytes = fixture_bytes(SYLS, &[('你', 0), ('好', 1)], &[("你好", &[0, 1])]);
        assert!(PinyinTable::from_bytes(&bytes).is_ok(), "fixture must parse");
    }

    #[test]
    fn rejects_bad_magic_and_truncated_counts() {
        assert!(PinyinTable::from_bytes(b"XXXX").is_err());
        assert!(PinyinTable::from_bytes(b"FZPY\x01\x00").is_err());
    }

    #[test]
    fn splits_initials_finals_and_tones() {
        assert_eq!(split_syllable("ni3"), Some(("n".into(), "i".into(), 3)));
        assert_eq!(split_syllable("ai4"), Some(("Ø".into(), "ai".into(), 4)));
        assert_eq!(split_syllable("wen2"), Some(("w".into(), "en".into(), 2)));
        assert_eq!(split_syllable("yue4"), Some(("y".into(), "ue".into(), 4)));
        assert_eq!(split_syllable("liu4"), Some(("l".into(), "iu".into(), 4)));
        assert_eq!(split_syllable("gun3"), Some(("g".into(), "un".into(), 3)));
        // ü class keeps pypinyin's orthography: only lü/nü reach the map as v.
        assert_eq!(split_syllable("ju1"), Some(("j".into(), "u".into(), 1)));
        assert_eq!(split_syllable("xue2"), Some(("x".into(), "ue".into(), 2)));
        assert_eq!(split_syllable("lv4"), Some(("l".into(), "v".into(), 4)));
        assert_eq!(split_syllable("er4"), Some(("Ø".into(), "er".into(), 4)));
        assert_eq!(split_syllable("nope"), None);
    }

    #[test]
    fn expands_syllables_and_literals_into_tokens() {
        let rs = vec![Reading::Syllable("ni3".into()), Reading::Literal("，".into())];
        assert_eq!(expand(&rs), vec!["n", "i", "3", "，"]);
    }

    #[test]
    fn group_end_is_tone_digit_punctuation_or_space() {
        for t in ["1", "5", "，", "。", "？", " ", "!"] {
            assert!(is_group_end(t), "{t}");
        }
        for t in ["n", "ang", "Ø", "o"] {
            assert!(!is_group_end(t), "{t}");
        }
    }
}
