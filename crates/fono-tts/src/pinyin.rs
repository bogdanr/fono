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
    syllables: Vec<String>,
    single: HashMap<char, u16>,
    phrases: HashMap<String, Vec<u16>>,
    /// Longest phrase, bounding the longest-match search.
    max_phrase_chars: usize,
}

/// File name of the downloaded table inside the voice cache directory.
pub const TABLE_FILE: &str = "zh_pinyin.bin";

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
        // No capacity hint from the file: a corrupt count must not drive a huge
        // allocation before the truncation check rejects the table.
        let mut single = HashMap::new();
        for _ in 0..count {
            let cp = r.u32().context("read single codepoint")?;
            let idx = r.u16().context("read single syllable")?;
            let c = char::from_u32(cp).context("single table holds a non-scalar codepoint")?;
            single.insert(c, idx);
        }

        let count = r.u32().context("read phrase count")? as usize;
        let mut phrases = HashMap::new();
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

    /// Load the cached table, or log and return `None`.
    ///
    /// A missing or corrupt table must not take the whole local router down:
    /// the pinyin voice then fails per utterance with an actionable message,
    /// while the user's other languages keep working.
    pub fn load_cached(voices_dir: &Path) -> Option<std::sync::Arc<Self>> {
        let path = voices_dir.join(TABLE_FILE);
        match Self::load(&path) {
            Ok(table) => Some(std::sync::Arc::new(table)),
            Err(e) => {
                tracing::warn!(table = %path.display(), "pinyin table unavailable: {e:#}");
                None
            }
        }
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
                    WARN_SYLLABLE.call_once(|| {
                        tracing::warn!(
                            "pinyin table holds a syllable that is not TONE3; \
                             skipping such syllables (logged once)"
                        );
                    });
                }
            }
            Reading::Literal(token) => out.push(token.clone()),
        }
    }
    out
}

/// Chinese number reading, enough for the numbers assistant replies carry.
///
/// Dates and times keep upstream's TODO: a four-digit year is read digit by
/// digit because that is how a year is spoken, everything else is a quantity.
pub mod numbers {
    const DIGITS: [char; 10] = ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    const UNITS: [(&str, u32); 4] = [("千", 1000), ("百", 100), ("十", 10), ("", 1)];

    // Assistant replies can arrive with full-width digits and percent from a
    // Chinese model; treat them exactly like their ASCII forms.
    fn digit_value(c: char) -> Option<u32> {
        match c {
            '0'..='9' => Some(c as u32 - '0' as u32),
            '\u{FF10}'..='\u{FF19}' => Some(c as u32 - '\u{FF10}' as u32),
            _ => None,
        }
    }

    fn is_digit(c: char) -> bool {
        digit_value(c).is_some()
    }

    fn is_minus(c: char) -> bool {
        c == '-' || c == '\u{FF0D}'
    }

    fn is_point(c: char) -> bool {
        c == '.' || c == '\u{FF0E}'
    }

    fn is_percent(c: char) -> bool {
        c == '%' || c == '\u{FF05}'
    }

    /// Replace digit runs in `text` with the words a Mandarin speaker says.
    pub fn expand(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len() * 2);
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let numeric =
                is_digit(c) || (is_minus(c) && chars.get(i + 1).is_some_and(|n| is_digit(*n)));
            if !numeric {
                out.push(c);
                i += 1;
                continue;
            }

            let negative = is_minus(c);
            if negative {
                // Only a word-start minus is a sign. `3-5天` and `2026-12-02`
                // are ranges/dates: drop the hyphen and read the digits.
                let prev = i.checked_sub(1).and_then(|p| chars.get(p)).copied();
                if prev.is_some_and(char::is_alphanumeric) {
                    i += 1;
                    continue;
                }
                i += 1;
            }
            let int_start = i;
            while i < chars.len() && is_digit(chars[i]) {
                i += 1;
            }
            let int_digits: String = chars[int_start..i].iter().collect();
            let fraction = if chars.get(i).copied().is_some_and(is_point)
                && chars.get(i + 1).is_some_and(|n| is_digit(*n))
            {
                i += 1;
                let frac_start = i;
                while i < chars.len() && is_digit(chars[i]) {
                    i += 1;
                }
                Some(chars[frac_start..i].iter().collect::<String>())
            } else {
                None
            };
            let percent = chars.get(i).copied().is_some_and(is_percent);
            if percent {
                i += 1;
            }
            // A four-digit year is spoken digit by digit (二零二六), not as the
            // quantity 两千零二十六.
            let year = chars.get(i) == Some(&'年')
                && fraction.is_none()
                && !percent
                && !negative
                && int_digits.chars().count() == 4;

            let mut words = String::new();
            if negative {
                words.push('负');
            }
            if percent {
                words.push_str("百分之");
            }
            let int_ascii: String = int_digits
                .chars()
                .filter_map(|c| digit_value(c).map(|d| char::from(b'0' + d as u8)))
                .collect();
            match int_ascii.parse::<u64>() {
                Ok(n) if !year => words.push_str(&integer_words(n)),
                _ => words.push_str(&digit_words(&int_digits)),
            }
            if let Some(frac) = fraction {
                words.push('点');
                words.push_str(&digit_words(&frac));
            }
            out.push_str(&words);
        }
        out
    }

    fn digit_words(digits: &str) -> String {
        digits.chars().filter_map(|c| digit_value(c).map(|d| DIGITS[d as usize])).collect()
    }

    fn integer_words(n: u64) -> String {
        if n == 0 {
            return "零".to_string();
        }
        // Beyond 亿 the grouping stops being worth code; Chinese TTS rarely
        // sees such numbers, and digit-by-digit is still intelligible.
        if n >= 100_000_000_000 {
            return digit_words(&n.to_string());
        }
        let yi = (n / 100_000_000) as u32;
        let wan = ((n / 10_000) % 10_000) as u32;
        let ge = (n % 10_000) as u32;
        let mut out = String::new();

        if yi > 0 {
            out.push_str(&under_10k(yi, true));
            out.push('亿');
        }
        if wan > 0 {
            if !out.is_empty() && wan < 1000 {
                out.push('零');
            }
            let leading = out.is_empty();
            out.push_str(&under_10k(wan, leading));
            out.push('万');
        } else if !out.is_empty() && ge > 0 && ge < 1000 {
            out.push('零');
        }
        if ge > 0 {
            if !out.is_empty() && !out.ends_with('零') && ge < 1000 {
                out.push('零');
            }
            let leading = out.is_empty();
            out.push_str(&under_10k(ge, leading));
        }
        out
    }

    /// Read 1–9999. `leading` drops the `一` before a leading `十` (15 → 十五)
    /// and only applies to the first group of the whole number.
    fn under_10k(v: u32, leading: bool) -> String {
        let mut out = String::new();
        let mut zero_pending = false;
        for (unit, div) in UNITS {
            let d = (v / div) % 10;
            if d == 0 {
                if !out.is_empty() {
                    zero_pending = true;
                }
                continue;
            }
            if zero_pending {
                out.push('零');
                zero_pending = false;
            }
            if d == 1 && unit == "十" && leading && out.is_empty() {
                out.push('十');
                continue;
            }
            // Spoken Chinese uses 两 before 百/千 (两千零二十六).
            out.push(if d == 2 && (unit == "百" || unit == "千") {
                '两'
            } else {
                DIGITS[d as usize]
            });
            out.push_str(unit);
        }
        out
    }
}

/// Warn at most once per process about text the table cannot read.
static UNKNOWN_HAN: std::sync::Once = std::sync::Once::new();

/// Warn at most once per process about syllables the table cannot split.
static WARN_SYLLABLE: std::sync::Once = std::sync::Once::new();

fn is_han(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c)
}

impl PinyinTable {
    /// Turn text into readings: pinyin syllables for Han, literals otherwise.
    pub fn readings(&self, text: &str) -> Vec<Reading> {
        let text = numbers::expand(text);
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if is_han(c) {
                let max_len = self.max_phrase_chars.min(chars.len() - i);
                let mut hit: Option<(usize, &Vec<u16>)> = None;
                for len in (2..=max_len).rev() {
                    let key: String = chars[i..i + len].iter().collect();
                    if let Some(ids) = self.phrases.get(&key) {
                        hit = Some((len, ids));
                        break;
                    }
                }
                if let Some((len, ids)) = hit {
                    for &idx in ids {
                        out.push(Reading::Syllable(self.syllable(idx).to_string()));
                    }
                    i += len;
                    continue;
                }
                match self.single.get(&c) {
                    Some(&idx) => out.push(Reading::Syllable(self.syllable(idx).to_string())),
                    None => UNKNOWN_HAN.call_once(|| {
                        tracing::warn!(
                            "pinyin table has no reading for a Han character; skipping it"
                        );
                    }),
                }
            } else if c.is_ascii_alphabetic() {
                out.push(Reading::Literal(c.to_ascii_lowercase().to_string()));
            } else if c.is_whitespace() || GROUP_END_PUNCT.contains(&c) {
                out.push(Reading::Literal(c.to_string()));
            }
            i += 1;
        }
        out
    }

    fn syllable(&self, idx: u16) -> &str {
        self.syllables.get(idx as usize).map_or("", String::as_str)
    }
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

    fn table() -> PinyinTable {
        let syls: &[&str] = &[
            "yin2", "hang2", "chang2", "cheng2", "zhang3", "de5", "nian2", "er4", "ling2", "liu4",
            "yi1", "san1", "wu3", "shi2", "bai3", "dian3", "fen1", "zhi1", "qi1",
        ];
        let singles: &[(char, u16)] = &[
            ('银', 0),
            ('行', 1),
            ('长', 2),
            ('城', 3),
            ('得', 5),
            ('年', 6),
            ('二', 7),
            ('零', 8),
            ('六', 9),
            ('一', 10),
            ('三', 11),
            ('五', 12),
            ('十', 13),
            ('百', 14),
            ('点', 15),
            ('分', 16),
            ('之', 17),
            ('七', 18),
        ];
        PinyinTable::from_bytes(&fixture_bytes(
            syls,
            singles,
            &[
                ("银行", &[0, 1]),
                ("长城", &[2, 3]),
                ("长得", &[4, 5]),
                ("一百零五", &[10, 14, 8, 12]),
            ],
        ))
        .unwrap()
    }

    #[test]
    fn phrase_table_wins_polyphones() {
        let t = table();
        assert_eq!(
            t.readings("银行"),
            vec![Reading::Syllable("yin2".into()), Reading::Syllable("hang2".into())]
        );
        assert_eq!(
            t.readings("长城"),
            vec![Reading::Syllable("chang2".into()), Reading::Syllable("cheng2".into())]
        );
    }

    #[test]
    fn latin_punctuation_and_unknown_chars_do_not_panic() {
        assert_eq!(
            table().readings("OK"),
            vec![Reading::Literal("o".into()), Reading::Literal("k".into())]
        );
        assert_eq!(table().readings("，"), vec![Reading::Literal("，".into())]);
        assert_eq!(table().readings("🦀"), vec![]);
    }

    #[test]
    fn missing_table_is_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        assert!(PinyinTable::load_cached(dir.path()).is_none());
    }

    #[test]
    fn cached_table_loads() {
        let dir = tempfile::tempdir().unwrap();
        let singles = [('你', 0u16)];
        let bytes = fixture_bytes(&["ni3"], &singles, &[]);
        std::fs::write(dir.path().join(TABLE_FILE), bytes).unwrap();
        assert!(PinyinTable::load_cached(dir.path()).is_some());
    }

    #[test]
    fn chinese_numbers_are_read_as_words() {
        for (input, want) in [
            ("2026", "两千零二十六"),
            ("2026年", "二零二六年"),
            ("15", "十五"),
            ("25度", "二十五度"),
            ("105", "一百零五"),
            ("3.5", "三点五"),
            ("70%", "百分之七十"),
            ("-7", "负七"),
        ] {
            assert_eq!(numbers::expand(input), want, "{input}");
        }
    }

    #[test]
    fn a_huge_declared_count_is_rejected_without_allocating() {
        let mut b = b"FZPY\x01\x00".to_vec();
        b.extend_from_slice(&0u16.to_le_bytes()); // no syllables
        b.extend_from_slice(&u32::MAX.to_le_bytes()); // corrupt single count
        assert!(PinyinTable::from_bytes(&b).is_err());
    }

    #[test]
    fn full_width_digits_and_percent_are_read() {
        assert_eq!(numbers::expand("９５％"), "百分之九十五");
        assert_eq!(numbers::expand("２０２６年"), "二零二六年");
    }

    #[test]
    fn a_hyphen_inside_a_number_is_not_a_minus() {
        assert_eq!(numbers::expand("3-5天"), "三五天");
        assert!(!numbers::expand("2026-12-02").contains('负'));
        assert_eq!(numbers::expand("-7度"), "负七度");
    }

    #[test]
    fn digits_inside_sentences_become_syllables() {
        let t = table();
        let got = expand(&t.readings("2026年"));
        assert_eq!(
            got,
            vec!["Ø", "er", "4", "l", "ing", "2", "Ø", "er", "4", "l", "iu", "4", "n", "ian", "2"]
        );
    }
}
