// SPDX-License-Identifier: GPL-3.0-only
//! Language selection plumbing for STT backends.
//!
//! A user can specify a list of BCP-47 language codes that fono should
//! restrict speech-to-text to. The list semantics are:
//!
//! * empty → unconstrained Whisper auto-detect (historical `language =
//!   "auto"` behaviour);
//! * one entry → that language is **forced** as if the user had typed
//!   `language = "en"` in v0.1 configs;
//! * two or more entries → **constrained auto-detect**: Whisper still
//!   picks, but only from the supplied set. Local Whisper enforces this
//!   by running `lang_detect` on the audio prefix and argmaxing over
//!   the masked subset; cloud STT degrades gracefully via
//!   post-validation (see `cloud_rerun_on_language_mismatch` in
//!   `[general]`).
//!
//! Codes are normalised on entry (trimmed, lowercased, the alias
//! `"auto"` is dropped). Duplicates are collapsed.

use std::fmt;

/// Effective language selection for a single STT call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LanguageSelection {
    /// No constraint — let the backend auto-detect across every
    /// language it knows.
    #[default]
    Auto,
    /// Force a single language. Backends MUST pass this code through
    /// to the underlying engine (Whisper `set_language`, cloud
    /// `language=` form field, …).
    Forced(String),
    /// Allow-list of two or more languages. Backends MUST refuse to
    /// emit a transcription tagged with any code outside this set;
    /// see the module docstring for the per-backend mechanism.
    AllowList(Vec<String>),
}

impl LanguageSelection {
    /// Build a selection from a config-style list, applying
    /// normalisation rules. Returns [`Self::Auto`] when the list is
    /// empty or every entry is the alias `"auto"`.
    #[must_use]
    pub fn from_config(codes: &[String]) -> Self {
        let normalised = normalise_codes(codes);
        match normalised.len() {
            0 => Self::Auto,
            1 => Self::Forced(normalised.into_iter().next().expect("len==1")),
            _ => Self::AllowList(normalised),
        }
    }

    /// Build a selection from a comma-separated string (CLI / wizard
    /// flow). Whitespace and case are normalised; the alias `"auto"`
    /// collapses to [`Self::Auto`].
    #[must_use]
    pub fn parse_csv(s: &str) -> Self {
        let codes: Vec<String> =
            s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        Self::from_config(&codes)
    }

    /// `true` when no constraint is in effect.
    #[must_use]
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }

    /// Last-resort single BCP-47 code for transports that physically
    /// cannot accept a peer set (local Whisper's `set_language`,
    /// single-language cloud `language=` form fields when no cache
    /// hint is available, …). **Do not** use this as a "primary
    /// language" notion in user-visible code paths — Fono treats every
    /// entry in `general.languages` as an equal peer and order is
    /// cosmetic. The plumbing-level fallback is: forced code itself,
    /// or first allow-list entry, or `None` for auto.
    #[must_use]
    pub fn fallback_hint(&self) -> Option<&str> {
        match self {
            Self::Auto => None,
            Self::Forced(c) => Some(c.as_str()),
            Self::AllowList(v) => v.first().map(String::as_str),
        }
    }

    /// All codes in the selection (single-element slice for forced;
    /// empty for auto). Iteration order is the user's configured
    /// order, used by `WhisperLocal::lang_detect` masking and by the
    /// cloud post-validation path.
    #[must_use]
    pub fn codes(&self) -> &[String] {
        match self {
            Self::Auto => &[],
            Self::Forced(_) => std::slice::from_ref(self.forced_owned().expect("Forced")),
            Self::AllowList(v) => v.as_slice(),
        }
    }

    fn forced_owned(&self) -> Option<&String> {
        if let Self::Forced(c) = self {
            Some(c)
        } else {
            None
        }
    }

    /// `true` when `code` is allowed under this selection. Auto
    /// allows everything. Comparison is case-insensitive.
    #[must_use]
    pub fn contains(&self, code: &str) -> bool {
        let lc = code.trim().to_ascii_lowercase();
        match self {
            Self::Auto => true,
            Self::Forced(c) => c.eq_ignore_ascii_case(&lc),
            Self::AllowList(v) => v.iter().any(|c| c.eq_ignore_ascii_case(&lc)),
        }
    }

    /// Apply a per-call override. Used by the bench harness and
    /// `fono record --language XX` to force a single code regardless
    /// of the configured allow-list.
    #[must_use]
    pub fn with_override(self, override_code: Option<&str>) -> Self {
        match override_code.map(str::trim) {
            None | Some("") => self,
            Some("auto") => Self::Auto,
            Some(code) => Self::Forced(bare_code(code)),
        }
    }
}

impl fmt::Display for LanguageSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Forced(c) => write!(f, "forced({c})"),
            Self::AllowList(v) => write!(f, "allow-list({})", v.join(",")),
        }
    }
}

/// `" pt-BR "` → `"pt"`. The region picks an accent for the voice; speech
/// models know languages only, and some refuse the longer code.
fn bare_code(code: &str) -> String {
    code.trim().split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase()
}

/// Trim, lowercase, drop empties + the `"auto"` alias, deduplicate
/// while preserving first-seen order.
fn normalise_codes(codes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(codes.len());
    for raw in codes {
        let lc = bare_code(raw);
        if lc.is_empty() || lc == "auto" {
            continue;
        }
        if !out.contains(&lc) {
            out.push(lc);
        }
    }
    out
}

/// Normalise a detected language identifier (alpha-2 code, alpha-3
/// ISO 639-2/3 code, or full English name) to its alpha-2 form for
/// `LanguageSelection::contains` checks.
///
/// Cloud STT `verbose_json` responses echo `language` as the full English
/// name (`"english"`, `"russian"`, `"bulgarian"`), while ElevenLabs Scribe
/// returns alpha-3 ISO 639-2/3 codes (`"eng"`, `"ron"`, `"deu"`); user
/// configs and `LanguageSelection::AllowList` use the alpha-2 code (`"en"`,
/// `"ru"`, `"bg"`). Without normalisation, the post-validation gate would
/// never fire because `"bulgarian" != "bg"` and the language-mismatch
/// warning would spuriously trip on every Scribe transcription because
/// `"ron" != "ro"`.
///
/// Unknown names pass through lowercased as-is — safe default: an
/// unrecognised name will not match the allow-list, so the rerun gate
/// fires (which is the conservative outcome for an unexpected detection).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn whisper_lang_to_code(s: &str) -> String {
    let lc = s.trim().to_ascii_lowercase();
    if lc.len() == 2 {
        return lc;
    }
    if lc.len() == 3 {
        // ISO 639-2/3 alpha-3 → alpha-2. Codes with no alpha-2 form
        // (e.g. `haw`, `yue`) and unknown triplets pass through as-is.
        return iso639_3_to_1(&lc).map_or_else(|| lc.clone(), str::to_string);
    }
    let code = match lc.as_str() {
        "english" => "en",
        "chinese" | "mandarin" => "zh",
        "german" => "de",
        "spanish" | "castilian" => "es",
        "russian" => "ru",
        "korean" => "ko",
        "french" => "fr",
        "japanese" => "ja",
        "portuguese" => "pt",
        "turkish" => "tr",
        "polish" => "pl",
        "catalan" | "valencian" => "ca",
        "dutch" | "flemish" => "nl",
        "arabic" => "ar",
        "swedish" => "sv",
        "italian" => "it",
        "indonesian" => "id",
        "hindi" => "hi",
        "finnish" => "fi",
        "vietnamese" => "vi",
        "hebrew" => "he",
        "ukrainian" => "uk",
        "greek" => "el",
        "malay" => "ms",
        "czech" => "cs",
        "romanian" | "moldavian" | "moldovan" => "ro",
        "danish" => "da",
        "hungarian" => "hu",
        "tamil" => "ta",
        "norwegian" => "no",
        "thai" => "th",
        "urdu" => "ur",
        "croatian" => "hr",
        "bulgarian" => "bg",
        "lithuanian" => "lt",
        "latin" => "la",
        "maori" => "mi",
        "malayalam" => "ml",
        "welsh" => "cy",
        "slovak" => "sk",
        "telugu" => "te",
        "persian" => "fa",
        "latvian" => "lv",
        "bengali" => "bn",
        "serbian" => "sr",
        "azerbaijani" => "az",
        "slovenian" => "sl",
        "kannada" => "kn",
        "estonian" => "et",
        "macedonian" => "mk",
        "breton" => "br",
        "basque" => "eu",
        "icelandic" => "is",
        "armenian" => "hy",
        "nepali" => "ne",
        "mongolian" => "mn",
        "bosnian" => "bs",
        "kazakh" => "kk",
        "albanian" => "sq",
        "swahili" => "sw",
        "galician" => "gl",
        "marathi" => "mr",
        "punjabi" | "panjabi" => "pa",
        "sinhala" | "sinhalese" => "si",
        "khmer" => "km",
        "shona" => "sn",
        "yoruba" => "yo",
        "somali" => "so",
        "afrikaans" => "af",
        "occitan" => "oc",
        "georgian" => "ka",
        "belarusian" => "be",
        "tajik" => "tg",
        "sindhi" => "sd",
        "gujarati" => "gu",
        "amharic" => "am",
        "yiddish" => "yi",
        "lao" => "lo",
        "uzbek" => "uz",
        "faroese" => "fo",
        "haitian creole" | "haitian" => "ht",
        "pashto" | "pushto" => "ps",
        "turkmen" => "tk",
        "nynorsk" => "nn",
        "maltese" => "mt",
        "sanskrit" => "sa",
        "luxembourgish" | "letzeburgesch" => "lb",
        "myanmar" | "burmese" => "my",
        "tibetan" => "bo",
        "tagalog" | "filipino" => "tl",
        "malagasy" => "mg",
        "assamese" => "as",
        "tatar" => "tt",
        "hawaiian" => "haw",
        "lingala" => "ln",
        "hausa" => "ha",
        "bashkir" => "ba",
        "javanese" => "jw",
        "sundanese" => "su",
        "cantonese" => "yue",
        _ => return lc,
    };
    code.to_string()
}

/// Map an alpha-3 ISO 639-2/3 language code to its alpha-2 ISO 639-1
/// form, covering the language universe Fono supports (the Whisper +
/// ElevenLabs Scribe set). Both bibliographic (B) and terminological
/// (T) 639-2 variants are accepted where they differ (e.g. `ger`/`deu`
/// for German, `rum`/`ron` for Romanian).
///
/// Returns `None` for codes that have no alpha-2 form (e.g. `haw`,
/// `yue`) or that are not recognised; callers keep the input as-is.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn iso639_3_to_1(code: &str) -> Option<&'static str> {
    let c = match code.trim().to_ascii_lowercase().as_str() {
        "eng" => "en",
        "zho" | "chi" | "cmn" => "zh",
        "deu" | "ger" => "de",
        "spa" => "es",
        "rus" => "ru",
        "kor" => "ko",
        "fra" | "fre" => "fr",
        "jpn" => "ja",
        "por" => "pt",
        "tur" => "tr",
        "pol" => "pl",
        "cat" => "ca",
        "nld" | "dut" => "nl",
        "ara" => "ar",
        "swe" => "sv",
        "ita" => "it",
        "ind" => "id",
        "hin" => "hi",
        "fin" => "fi",
        "vie" => "vi",
        "heb" => "he",
        "ukr" => "uk",
        "ell" | "gre" => "el",
        "msa" | "may" => "ms",
        "ces" | "cze" => "cs",
        "ron" | "rum" => "ro",
        "dan" => "da",
        "hun" => "hu",
        "tam" => "ta",
        "nor" => "no",
        "tha" => "th",
        "urd" => "ur",
        "hrv" => "hr",
        "bul" => "bg",
        "lit" => "lt",
        "lat" => "la",
        "mri" | "mao" => "mi",
        "mal" => "ml",
        "cym" | "wel" => "cy",
        "slk" | "slo" => "sk",
        "tel" => "te",
        "fas" | "per" => "fa",
        "lav" => "lv",
        "ben" => "bn",
        "srp" => "sr",
        "aze" => "az",
        "slv" => "sl",
        "kan" => "kn",
        "est" => "et",
        "mkd" | "mac" => "mk",
        "bre" => "br",
        "eus" | "baq" => "eu",
        "isl" | "ice" => "is",
        "hye" | "arm" => "hy",
        "nep" => "ne",
        "mon" => "mn",
        "bos" => "bs",
        "kaz" => "kk",
        "sqi" | "alb" => "sq",
        "swa" => "sw",
        "glg" => "gl",
        "mar" => "mr",
        "pan" => "pa",
        "sin" => "si",
        "khm" => "km",
        "sna" => "sn",
        "yor" => "yo",
        "som" => "so",
        "afr" => "af",
        "oci" => "oc",
        "kat" | "geo" => "ka",
        "bel" => "be",
        "tgk" => "tg",
        "snd" => "sd",
        "guj" => "gu",
        "amh" => "am",
        "yid" => "yi",
        "lao" => "lo",
        "uzb" => "uz",
        "fao" => "fo",
        "hat" => "ht",
        "pus" => "ps",
        "tuk" => "tk",
        "nno" => "nn",
        "mlt" => "mt",
        "san" => "sa",
        "ltz" => "lb",
        "mya" | "bur" => "my",
        "bod" | "tib" => "bo",
        "tgl" => "tl",
        "mlg" => "mg",
        "asm" => "as",
        "tat" => "tt",
        "lin" => "ln",
        "hau" => "ha",
        "bak" => "ba",
        "jav" => "jw",
        "sun" => "su",
        _ => return None,
    };
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_is_auto() {
        let s = LanguageSelection::from_config(&[]);
        assert!(s.is_auto());
        assert!(matches!(s, LanguageSelection::Auto));
    }

    #[test]
    fn auto_alias_collapses_to_auto() {
        let codes = vec!["auto".to_string()];
        assert!(matches!(LanguageSelection::from_config(&codes), LanguageSelection::Auto));
    }

    #[test]
    fn single_entry_becomes_forced_lowercased() {
        let codes = vec!["EN".to_string()];
        let s = LanguageSelection::from_config(&codes);
        match s {
            LanguageSelection::Forced(c) => assert_eq!(c, "en"),
            other => panic!("expected Forced, got {other:?}"),
        }
    }

    #[test]
    fn multi_entry_becomes_allow_list_and_dedupes() {
        let codes = vec!["en".to_string(), " RO ".to_string(), "en".to_string(), "fr".to_string()];
        let s = LanguageSelection::from_config(&codes);
        match s {
            LanguageSelection::AllowList(v) => assert_eq!(v, vec!["en", "ro", "fr"]),
            other => panic!("expected AllowList, got {other:?}"),
        }
    }

    #[test]
    fn a_region_is_for_the_voice_not_for_speech_recognition() {
        let codes = ["pt-BR".to_string(), "pt".to_string(), "en_GB".to_string()];
        assert_eq!(LanguageSelection::from_config(&codes).codes(), ["pt", "en"]);
        let forced = LanguageSelection::Auto.with_override(Some("pt-BR"));
        assert_eq!(forced.fallback_hint(), Some("pt"));
    }

    #[test]
    fn parse_csv_handles_spaces_and_auto() {
        assert!(LanguageSelection::parse_csv("auto").is_auto());
        assert!(LanguageSelection::parse_csv("   ").is_auto());
        let s = LanguageSelection::parse_csv("en, ro , fr");
        assert!(matches!(s, LanguageSelection::AllowList(_)));
        assert_eq!(s.codes(), &["en".to_string(), "ro".to_string(), "fr".to_string()]);
    }

    #[test]
    fn fallback_hint_picks_first() {
        assert_eq!(LanguageSelection::Auto.fallback_hint(), None);
        assert_eq!(LanguageSelection::Forced("en".into()).fallback_hint(), Some("en"));
        assert_eq!(
            LanguageSelection::AllowList(vec!["en".into(), "ro".into()]).fallback_hint(),
            Some("en")
        );
    }

    #[test]
    fn contains_is_case_insensitive() {
        let s = LanguageSelection::AllowList(vec!["en".into(), "ro".into()]);
        assert!(s.contains("EN"));
        assert!(s.contains("ro"));
        assert!(!s.contains("fr"));
        assert!(LanguageSelection::Auto.contains("anything"));
    }

    #[test]
    fn override_replaces_or_clears() {
        let base = LanguageSelection::AllowList(vec!["en".into(), "ro".into()]);
        let f = base.clone().with_override(Some("FR"));
        assert!(matches!(f, LanguageSelection::Forced(ref c) if c == "fr"));
        let a = base.clone().with_override(Some("auto"));
        assert!(a.is_auto());
        let same = base.clone().with_override(None);
        assert_eq!(same, base);
    }

    #[test]
    fn iso639_3_alpha3_codes_normalise_to_alpha2() {
        // ElevenLabs Scribe emits alpha-3; these must collapse so the
        // allow-list gate and the downstream TTS hint see alpha-2.
        assert_eq!(whisper_lang_to_code("ron"), "ro");
        assert_eq!(whisper_lang_to_code("eng"), "en");
        assert_eq!(whisper_lang_to_code("deu"), "de");
        assert_eq!(whisper_lang_to_code("FRA"), "fr");
        // Bibliographic 639-2 variants resolve too.
        assert_eq!(whisper_lang_to_code("ger"), "de");
        assert_eq!(whisper_lang_to_code("rum"), "ro");
    }

    #[test]
    fn alpha2_and_full_names_still_normalise() {
        // Regression guard: the alpha-3 branch must not break the
        // existing alpha-2 passthrough or English-name mapping.
        assert_eq!(whisper_lang_to_code("ro"), "ro");
        assert_eq!(whisper_lang_to_code("EN"), "en");
        assert_eq!(whisper_lang_to_code("romanian"), "ro");
        assert_eq!(whisper_lang_to_code("bulgarian"), "bg");
    }

    #[test]
    fn alpha3_without_alpha2_passes_through() {
        // No alpha-2 form exists — keep the input rather than guess.
        assert_eq!(whisper_lang_to_code("haw"), "haw");
        assert_eq!(whisper_lang_to_code("yue"), "yue");
        // Unknown triplet is preserved (conservative: won't match the
        // allow-list, so the mismatch gate fires).
        assert_eq!(whisper_lang_to_code("xyz"), "xyz");
        assert_eq!(iso639_3_to_1("xyz"), None);
        assert_eq!(iso639_3_to_1("ron"), Some("ro"));
    }

    #[test]
    fn allow_list_accepts_normalised_alpha3() {
        // The exact failure from the bug report: Scribe returns "ron",
        // allow-list is ["ro", "en"]; the mismatch warning must NOT fire.
        let s = LanguageSelection::AllowList(vec!["ro".into(), "en".into()]);
        assert!(s.contains(&whisper_lang_to_code("ron")));
        assert!(s.contains(&whisper_lang_to_code("eng")));
    }
}
