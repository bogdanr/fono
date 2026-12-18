// SPDX-License-Identifier: GPL-3.0-only
//! Every voice a TTS backend offers, with a name, gender and language.
//!
//! The [palette](crate::voice_palette) is a short list of voices that
//! automatic per-program assignment draws from. This is the long list
//! behind it: what `fono voices list --all` prints and the settings page
//! offers, and what lets a voice be named ("Ioana") instead of given by
//! its id (`flux-ioana-ro`).
//!
//! A catalogue comes from two places. Providers with a listing API
//! (ElevenLabs, Cartesia, Fish Audio, Deepgram's Aura voices) are fetched by
//! `fono-tts` and cached on disk; the parsers for their responses live
//! here so they can be tested without a network. Providers with a fixed
//! voice set (OpenAI, Gemini, Groq, Speechmatics, Deepgram's Flux voices)
//! are [built in](builtin). Reading never fails: a missing or broken cache
//! falls back to the built-in list.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::voice_palette::Gender;

/// One voice of a TTS backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceInfo {
    /// The backend's wire id: what the TTS client sends.
    pub id: String,
    /// Display name ("Sarah", "Ioana").
    pub name: String,
    /// Canonical gender token (`"female"` / `"male"` / `"neutral"`).
    pub gender: String,
    /// Bare language codes the voice is made for (`["ro"]`). Empty when the
    /// voice speaks whatever language the text is in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// A few words about the voice: accent or character.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl VoiceInfo {
    fn new(id: &str, name: &str, gender: Gender, languages: &[&str], note: &str) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            gender: gender.as_str().to_string(),
            languages: languages.iter().map(|l| (*l).to_string()).collect(),
            note: note.to_string(),
        }
    }

    /// Parsed gender ([`Gender::Neutral`] when the token is unknown).
    #[must_use]
    pub fn gender(&self) -> Gender {
        Gender::parse(&self.gender).unwrap_or(Gender::Neutral)
    }

    /// Whether the voice suits text in `lang` (a code such as `ro` or
    /// `en-GB`): it is made for that language, or for any.
    #[must_use]
    pub fn speaks(&self, lang: &str) -> bool {
        let bare = bare_lang(lang);
        self.languages.is_empty() || self.languages.contains(&bare)
    }
}

/// `"EN_gb"` → `"en"`.
fn bare_lang(tag: &str) -> String {
    tag.trim().split(['-', '_']).next().unwrap_or("").to_lowercase()
}

/// A backend's voices, as cached on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceCatalog {
    /// Backend id this catalogue belongs to (e.g. `"elevenlabs"`).
    pub backend: String,
    /// Unix seconds at which the list was fetched; 0 for a built-in list.
    pub fetched_at_unix: u64,
    pub voices: Vec<VoiceInfo>,
}

impl VoiceCatalog {
    /// On-disk path: `<cache_dir>/voices/catalog/<backend>.json`.
    #[must_use]
    pub fn cache_path(cache_dir: &Path, backend: &str) -> PathBuf {
        cache_dir.join("voices").join("catalog").join(format!("{backend}.json"))
    }

    /// The cached list for `backend`, or `None` on any error.
    #[must_use]
    pub fn load_cached(cache_dir: &Path, backend: &str) -> Option<Self> {
        let bytes = std::fs::read(Self::cache_path(cache_dir, backend)).ok()?;
        let parsed: Self = serde_json::from_slice(&bytes).ok()?;
        (parsed.backend == backend && !parsed.voices.is_empty()).then_some(parsed)
    }

    /// The voices of `backend`: the cached list when there is one, with
    /// any [built-in](builtin) voices it lacks added, else the built-in
    /// list alone.
    #[must_use]
    pub fn load(cache_dir: Option<&Path>, backend: &str) -> Self {
        let cached = cache_dir.and_then(|dir| Self::load_cached(dir, backend));
        let mut catalog = cached.unwrap_or_else(|| Self {
            backend: backend.to_string(),
            fetched_at_unix: 0,
            voices: Vec::new(),
        });
        for voice in builtin(backend) {
            if !catalog.voices.iter().any(|v| v.id == voice.id) {
                catalog.voices.push(voice);
            }
        }
        catalog
    }

    /// Write the list to the cache, creating directories as needed.
    ///
    /// # Errors
    /// Filesystem and serialisation errors.
    pub fn save(&self, cache_dir: &Path) -> std::io::Result<()> {
        let path = Self::cache_path(cache_dir, &self.backend);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, json)
    }

    /// Whether the list was fetched more than `max_age_secs` ago. A
    /// built-in list (never fetched) is always stale.
    #[must_use]
    pub fn is_stale(&self, now_unix: u64, max_age_secs: u64) -> bool {
        now_unix.saturating_sub(self.fetched_at_unix) >= max_age_secs
    }

    /// Voices for `lang` and of `gender`; `None` does not filter.
    #[must_use]
    pub fn matching(&self, lang: Option<&str>, gender: Option<Gender>) -> Vec<&VoiceInfo> {
        self.voices
            .iter()
            .filter(|v| lang.is_none_or(|l| v.speaks(l)))
            .filter(|v| gender.is_none_or(|g| v.gender() == g))
            .collect()
    }

    /// Look a voice up by what a user typed: its id, else its name,
    /// ignoring case. Several voices can share a name (Deepgram has a
    /// "Hoa" in English and in Vietnamese); the first listed wins, and the
    /// id always picks exactly one.
    #[must_use]
    pub fn find(&self, token: &str) -> Option<&VoiceInfo> {
        let t = token.trim();
        if t.is_empty() {
            return None;
        }
        self.voices
            .iter()
            .find(|v| v.id == t)
            .or_else(|| self.voices.iter().find(|v| v.name.eq_ignore_ascii_case(t)))
    }
}

/// Backends whose voice list can be fetched from the provider.
#[must_use]
pub fn is_fetchable(backend: &str) -> bool {
    matches!(backend, "elevenlabs" | "cartesia" | "deepgram" | "fish")
}

/// Deepgram's Flux voices, one per line as `<voice>-<lang>|<F|M>|<accent>`.
/// Taken from Deepgram's voice page on 2026-12-16, when all 356
/// synthesised; `GET /v1/models` does not list them.
const DEEPGRAM_FLUX: &str = include_str!("deepgram_flux_voices.txt");

/// Gemini's 30 prebuilt voices as `(name, gender, style)`. Names and
/// styles are from Google's speech-generation page (2026-12-16); genders
/// follow Google Cloud's voice table for the same names.
const GEMINI: &[(&str, Gender, &str)] = &[
    ("Zephyr", Gender::Female, "Bright"),
    ("Puck", Gender::Male, "Upbeat"),
    ("Charon", Gender::Male, "Informative"),
    ("Kore", Gender::Female, "Firm"),
    ("Fenrir", Gender::Male, "Excitable"),
    ("Leda", Gender::Female, "Youthful"),
    ("Orus", Gender::Male, "Firm"),
    ("Aoede", Gender::Female, "Breezy"),
    ("Callirrhoe", Gender::Female, "Easy-going"),
    ("Autonoe", Gender::Female, "Bright"),
    ("Enceladus", Gender::Male, "Breathy"),
    ("Iapetus", Gender::Male, "Clear"),
    ("Umbriel", Gender::Male, "Easy-going"),
    ("Algieba", Gender::Male, "Smooth"),
    ("Despina", Gender::Female, "Smooth"),
    ("Erinome", Gender::Female, "Clear"),
    ("Algenib", Gender::Male, "Gravelly"),
    ("Rasalgethi", Gender::Male, "Informative"),
    ("Laomedeia", Gender::Female, "Upbeat"),
    ("Achernar", Gender::Female, "Soft"),
    ("Alnilam", Gender::Male, "Firm"),
    ("Schedar", Gender::Male, "Even"),
    ("Gacrux", Gender::Female, "Mature"),
    ("Pulcherrima", Gender::Female, "Forward"),
    ("Achird", Gender::Male, "Friendly"),
    ("Zubenelgenubi", Gender::Male, "Casual"),
    ("Vindemiatrix", Gender::Female, "Gentle"),
    ("Sadachbia", Gender::Male, "Lively"),
    ("Sadaltager", Gender::Male, "Knowledgeable"),
    ("Sulafat", Gender::Female, "Warm"),
];

/// Names for palette voices whose id says nothing (`EXAVITQu4vr4xnSDxMaL`).
/// Used until the provider's own list has been fetched.
const OPAQUE_ID_NAMES: &[(&str, &str)] = &[
    ("EXAVITQu4vr4xnSDxMaL", "Sarah"),
    ("XrExE9yKIg1WjnnlVkGX", "Matilda"),
    ("Xb7hH8MSUJpSbSDYk0k2", "Alice"),
    ("JBFqnCBsd6RMkjVDRZzb", "George"),
    ("TX3LPaxmHKxFdv7VOQHJ", "Liam"),
    ("CwhRBWXzGAHq8TQ4Fs17", "Roger"),
    ("a0e99841-438c-4a64-b679-ae501e7d6091", "Sonic English Female"),
];

/// The voices known for `backend` without asking the provider: the full
/// set where it is fixed, else the catalogue's curated palette.
#[must_use]
pub fn builtin(backend: &str) -> Vec<VoiceInfo> {
    let mut out: Vec<VoiceInfo> = match backend {
        "gemini" => {
            GEMINI.iter().map(|(n, g, style)| VoiceInfo::new(n, n, *g, &[], style)).collect()
        }
        "deepgram" => DEEPGRAM_FLUX.lines().filter_map(parse_flux_line).collect(),
        _ => Vec::new(),
    };
    // Languages for a fixed set whose voices all speak the same one.
    let english_only = crate::provider_catalog::find(backend)
        .and_then(|p| p.tts.as_ref())
        .is_some_and(|t| t.english_only);
    for entry in crate::provider_catalog::tts_palette(backend).voices() {
        if out.iter().any(|v| v.id == entry.backend_id) {
            continue;
        }
        let id = entry.backend_id.as_str();
        let name = OPAQUE_ID_NAMES
            .iter()
            .find(|(i, _)| *i == id)
            .map_or_else(|| display_name(id), |(_, n)| (*n).to_string());
        // Cartesia's one built-in voice is its English preset.
        let languages: &[&str] = if english_only || backend == "cartesia" { &["en"] } else { &[] };
        out.push(VoiceInfo::new(id, &name, entry.gender, languages, ""));
    }
    out
}

/// `sienna-en|F|American` → the `flux-sienna-en` voice.
fn parse_flux_line(line: &str) -> Option<VoiceInfo> {
    let mut parts = line.split('|');
    let (voice_lang, gender, accent) = (parts.next()?, parts.next()?, parts.next()?);
    let (voice, lang) = voice_lang.rsplit_once('-')?;
    let gender = if gender == "M" { Gender::Male } else { Gender::Female };
    Some(VoiceInfo::new(
        &format!("flux-{voice_lang}"),
        &display_name(voice),
        gender,
        &[lang],
        accent,
    ))
}

/// A readable name for an id that is already a word: `marin` → `Marin`.
fn display_name(id: &str) -> String {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) if id.chars().all(|c| c.is_ascii_lowercase()) => {
            first.to_ascii_uppercase().to_string() + chars.as_str()
        }
        _ => id.to_string(),
    }
}

fn text<'a>(v: &'a serde_json::Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(serde_json::Value::as_str).unwrap_or("").trim()
}

fn gender_token(raw: &str) -> String {
    Gender::parse(raw).unwrap_or(Gender::Neutral).as_str().to_string()
}

/// Join the non-empty parts with ", ".
fn note_of(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(", ")
}

/// Parse ElevenLabs' `GET /v1/voices` (`{ "voices": [ { voice_id, name,
/// labels: { gender, accent, descriptive } } ] }`).
///
/// ElevenLabs names are "Roger - Laid-Back, Casual, Resonant"; the part
/// before the dash becomes the name and the rest joins the note. Every
/// voice speaks every language the model does, so `languages` stays empty.
#[must_use]
pub fn parse_elevenlabs(body: &serde_json::Value) -> Vec<VoiceInfo> {
    let Some(items) = body.get("voices").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| {
            let id = text(v, "/voice_id");
            let full = text(v, "/name");
            if id.is_empty() || full.is_empty() {
                return None;
            }
            let (name, tagline) = full.split_once(" - ").unwrap_or((full, ""));
            Some(VoiceInfo {
                id: id.to_string(),
                name: name.trim().to_string(),
                gender: gender_token(text(v, "/labels/gender")),
                languages: Vec::new(),
                note: note_of(&[text(v, "/labels/accent"), tagline.trim()]),
            })
        })
        .collect()
}

/// Parse one page of Cartesia's `GET /voices` (`{ "data": [ { id, name,
/// gender, language, country, tagline } ], "has_more": bool }`). Returns
/// the voices and, when there is another page, the id to pass as
/// `starting_after`.
#[must_use]
pub fn parse_cartesia_page(body: &serde_json::Value) -> (Vec<VoiceInfo>, Option<String>) {
    let Some(items) = body.get("data").and_then(serde_json::Value::as_array) else {
        return (Vec::new(), None);
    };
    let voices: Vec<VoiceInfo> = items
        .iter()
        .filter_map(|v| {
            let id = text(v, "/id");
            let name = text(v, "/name");
            if id.is_empty() || name.is_empty() {
                return None;
            }
            let lang = bare_lang(text(v, "/language"));
            Some(VoiceInfo {
                id: id.to_string(),
                name: name.to_string(),
                gender: gender_token(text(v, "/gender")),
                languages: if lang.is_empty() { Vec::new() } else { vec![lang] },
                note: note_of(&[text(v, "/country"), text(v, "/tagline")]),
            })
        })
        .collect();
    let more = body.get("has_more").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let next = if more { items.last().map(|v| text(v, "/id").to_string()) } else { None };
    (voices, next.filter(|id| !id.is_empty()))
}

/// Parse the `tts` array of Deepgram's `GET /v1/models` (`{ "tts": [ {
/// canonical_name, languages, metadata: { display_name, accent, tags } }
/// ] }`). Deepgram puts the gender in `tags` as `feminine`/`masculine`.
/// Only Aura voices are listed there (observed 2026-12-16).
#[must_use]
pub fn parse_deepgram_models(body: &serde_json::Value) -> Vec<VoiceInfo> {
    let Some(items) = body.get("tts").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = text(m, "/canonical_name");
            if id.is_empty() {
                return None;
            }
            let tags: Vec<&str> = m
                .pointer("/metadata/tags")
                .and_then(serde_json::Value::as_array)
                .map(|t| t.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            let gender = tags.iter().find_map(|t| Gender::parse(t)).unwrap_or(Gender::Neutral);
            let mut languages: Vec<String> = m
                .get("languages")
                .and_then(serde_json::Value::as_array)
                .map(|l| l.iter().filter_map(serde_json::Value::as_str).map(bare_lang).collect())
                .unwrap_or_default();
            languages.dedup();
            let name = match text(m, "/metadata/display_name") {
                "" => display_name(text(m, "/name")),
                n => n.to_string(),
            };
            Some(VoiceInfo {
                id: id.to_string(),
                name,
                gender: gender.as_str().to_string(),
                languages,
                note: text(m, "/metadata/accent").to_string(),
            })
        })
        .collect()
}

impl VoiceCatalog {
    /// The voices for the first language in `languages` other than
    /// English that this provider has voices for, with that language.
    /// A voice counts only when it names the language; one tied to no
    /// language is left out. Sorted by id, so a refreshed list with the
    /// same voices keeps each agent's voice. `None` when the user speaks
    /// only English or the provider has nothing for their languages.
    #[must_use]
    pub fn native_voices(&self, languages: &[String]) -> Option<(String, Vec<&VoiceInfo>)> {
        languages.iter().map(|l| bare_lang(l)).filter(|l| !l.is_empty() && l != "en").find_map(
            |lang| {
                let mut voices: Vec<&VoiceInfo> =
                    self.voices.iter().filter(|v| v.languages.contains(&lang)).collect();
                voices.sort_by(|a, b| a.id.cmp(&b.id));
                (!voices.is_empty()).then_some((lang, voices))
            },
        )
    }
}

/// Parse one page of Fish Audio's `GET /model` (`{ "items": [ { _id,
/// title, languages, tags, description } ] }`). Fish puts the gender in
/// `tags` as `male`/`female`. The note is the start of the description.
#[must_use]
pub fn parse_fish_page(body: &serde_json::Value) -> Vec<VoiceInfo> {
    let Some(items) = body.get("items").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let strings = |v: &serde_json::Value, key: &str| -> Vec<String> {
        v.get(key)
            .and_then(serde_json::Value::as_array)
            .map(|a| a.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    items
        .iter()
        .filter_map(|m| {
            let id = text(m, "/_id");
            let name = text(m, "/title");
            if id.is_empty() || name.is_empty() {
                return None;
            }
            let gender = strings(m, "tags")
                .iter()
                .find_map(|t| Gender::parse(t).filter(|g| *g != Gender::Neutral))
                .unwrap_or(Gender::Neutral);
            let mut languages: Vec<String> =
                strings(m, "languages").iter().map(|l| bare_lang(l)).collect();
            languages.dedup();
            let description = text(m, "/description");
            let note: String = description.lines().next().unwrap_or("").chars().take(60).collect();
            Some(VoiceInfo {
                id: id.to_string(),
                name: name.to_string(),
                gender: gender.as_str().to_string(),
                languages,
                note: note.trim().to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_voices_take_the_first_language_with_voices() {
        let v = |id: &str, langs: &[&str]| VoiceInfo {
            id: id.into(),
            name: id.into(),
            gender: "female".into(),
            languages: langs.iter().map(|l| (*l).to_string()).collect(),
            note: String::new(),
        };
        let cat = VoiceCatalog {
            backend: "x".into(),
            fetched_at_unix: 0,
            voices: vec![v("en1", &["en"]), v("ro2", &["ro"]), v("any", &[]), v("ro1", &["ro"])],
        };
        let langs = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        // German has no voices here, so Romanian is used; English never is.
        let (lang, voices) = cat.native_voices(&langs(&["en", "de", "ro-RO"])).unwrap();
        assert_eq!(lang, "ro");
        assert_eq!(voices.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["ro1", "ro2"]);
        assert!(cat.native_voices(&langs(&["en"])).is_none());
        assert!(cat.native_voices(&langs(&["de"])).is_none());
    }

    #[test]
    fn parses_fish_models() {
        let body = json!({ "total": 2, "items": [
            { "_id": "ed04", "title": "Ioana", "languages": ["ro"],
              "tags": ["young", "female", "calm"], "description": "Female young professional (RO)\nmore" },
            { "_id": "x1", "title": "Robot", "languages": ["en", "en-US", "ro"], "tags": ["any"] },
            { "_id": "", "title": "No id" },
        ]});
        let v = parse_fish_page(&body);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].name.as_str(), v[0].gender.as_str()), ("Ioana", "female"));
        assert_eq!(v[0].note, "Female young professional (RO)");
        assert_eq!(v[0].languages, vec!["ro"]);
        // A tag that is not a gender ("any" parses as neutral) is not one.
        assert_eq!(v[1].gender, "neutral");
        assert_eq!(v[1].languages, vec!["en", "ro"]);
        assert!(parse_fish_page(&json!({})).is_empty());
    }

    #[test]
    fn flux_table_parses_and_covers_the_palette() {
        let voices = builtin("deepgram");
        assert!(voices.len() > 300, "{}", voices.len());
        assert_eq!(DEEPGRAM_FLUX.lines().count(), voices.len(), "every line must parse");
        let ioana = voices.iter().find(|v| v.id == "flux-ioana-ro").expect("ioana");
        assert_eq!((ioana.name.as_str(), ioana.gender()), ("Ioana", Gender::Female));
        assert_eq!(ioana.languages, vec!["ro"]);
        assert_eq!(ioana.note, "Romanian");
        for entry in crate::provider_catalog::tts_palette("deepgram").voices() {
            let v = voices.iter().find(|v| v.id == entry.backend_id).expect("palette voice");
            assert_eq!(v.gender(), entry.gender, "{}", entry.backend_id);
        }
        let mut ids: Vec<_> = voices.iter().map(|v| v.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), voices.len(), "duplicate id");
    }

    /// The built-in list agrees with the curated palette wherever both
    /// name a voice, and gives every palette voice a readable name.
    #[test]
    fn builtin_lists_agree_with_the_palettes() {
        for backend in ["openai", "groq", "gemini", "elevenlabs", "cartesia", "speechmatics"] {
            let voices = builtin(backend);
            for entry in crate::provider_catalog::tts_palette(backend).voices() {
                let v = voices.iter().find(|v| v.id == entry.backend_id).expect("palette voice");
                assert_eq!(v.gender(), entry.gender, "{backend}/{}", entry.backend_id);
                assert!(v.name.len() < 24, "{backend}: {} needs a name", v.name);
            }
        }
        assert_eq!(builtin("gemini").len(), 30);
        assert_eq!(builtin("openai")[0].name, "Marin");
        assert_eq!(builtin("groq")[0].languages, vec!["en"], "English-only backend");
        assert!(builtin("openai")[0].languages.is_empty());
        assert_eq!(builtin("cartesia")[0].languages, vec!["en"]);
        assert!(builtin("nope").is_empty());
    }

    #[test]
    fn find_matches_id_then_name_ignoring_case() {
        let c = VoiceCatalog::load(None, "deepgram");
        assert_eq!(c.find("flux-hoa-vi").unwrap().id, "flux-hoa-vi");
        assert_eq!(c.find("ioana").unwrap().id, "flux-ioana-ro");
        assert_eq!(c.find(" Cosmin ").unwrap().id, "flux-cosmin-ro");
        // A shared name resolves to the first listed; the id disambiguates.
        assert_eq!(c.find("Hoa").unwrap().id, "flux-hoa-en");
        assert!(c.find("nobody").is_none());
        assert!(c.find("").is_none());
    }

    #[test]
    fn matching_filters_by_language_and_gender() {
        let c = VoiceCatalog::load(None, "deepgram");
        let ro: Vec<_> = c.matching(Some("ro-RO"), None).iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ro, vec!["flux-cosmin-ro", "flux-ioana-ro"]);
        let ro_f = c.matching(Some("ro"), Some(Gender::Female));
        assert_eq!(ro_f.len(), 1);
        // A voice with no language list speaks any language.
        let openai = VoiceCatalog::load(None, "openai");
        assert_eq!(openai.matching(Some("ro"), None).len(), openai.voices.len());
        assert_eq!(openai.matching(None, Some(Gender::Neutral)).len(), 1);
    }

    #[test]
    fn parses_elevenlabs_names_and_labels() {
        let body = json!({ "voices": [
            { "voice_id": "CwhR", "name": "Roger - Laid-Back, Casual, Resonant",
              "labels": { "gender": "male", "accent": "american" } },
            { "voice_id": "X", "name": "Plain" },
            { "voice_id": "", "name": "No id" },
        ]});
        let v = parse_elevenlabs(&body);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].name.as_str(), v[0].gender.as_str()), ("Roger", "male"));
        assert_eq!(v[0].note, "american, Laid-Back, Casual, Resonant");
        assert_eq!(
            (v[1].name.as_str(), v[1].gender.as_str(), v[1].note.as_str()),
            ("Plain", "neutral", "")
        );
        assert!(parse_elevenlabs(&json!({})).is_empty());
    }

    #[test]
    fn parses_cartesia_pages() {
        let body = json!({ "has_more": true, "data": [
            { "id": "u1", "name": "Miruna", "gender": "feminine", "language": "ro",
              "country": "RO", "tagline": "Warm Guide" },
            { "id": "u2", "name": "Max", "gender": "masculine", "language": "en" },
        ]});
        let (v, next) = parse_cartesia_page(&body);
        assert_eq!(next.as_deref(), Some("u2"));
        assert_eq!((v[0].gender.as_str(), v[0].note.as_str()), ("female", "RO, Warm Guide"));
        assert_eq!(v[0].languages, vec!["ro"]);
        let (_, next) = parse_cartesia_page(
            &json!({ "has_more": false, "data": [{ "id": "a", "name": "A" }] }),
        );
        assert!(next.is_none());
    }

    #[test]
    fn parses_deepgram_models() {
        let body = json!({ "tts": [
            { "name": "agathe", "canonical_name": "aura-2-agathe-fr", "languages": ["fr", "fr-FR"],
              "metadata": { "accent": "French", "display_name": "Agathe",
                            "tags": ["feminine", "cheerful"] } },
            { "name": "zeus", "canonical_name": "aura-zeus-en", "languages": ["en"],
              "metadata": { "tags": ["masculine"] } },
        ]});
        let v = parse_deepgram_models(&body);
        assert_eq!(v[0].id, "aura-2-agathe-fr");
        assert_eq!((v[0].name.as_str(), v[0].gender.as_str()), ("Agathe", "female"));
        assert_eq!(v[0].languages, vec!["fr"]);
        assert_eq!((v[1].name.as_str(), v[1].gender.as_str()), ("Zeus", "male"));
    }

    #[test]
    fn cache_round_trips_and_keeps_builtin_voices() {
        let dir = tempfile::tempdir().unwrap();
        assert!(VoiceCatalog::load_cached(dir.path(), "deepgram").is_none());
        let fetched = VoiceCatalog {
            backend: "deepgram".into(),
            fetched_at_unix: 1000,
            voices: vec![VoiceInfo::new("aura-2-thalia-en", "Thalia", Gender::Female, &["en"], "")],
        };
        fetched.save(dir.path()).unwrap();
        let loaded = VoiceCatalog::load(Some(dir.path()), "deepgram");
        assert_eq!(loaded.fetched_at_unix, 1000);
        assert_eq!(loaded.voices[0].id, "aura-2-thalia-en", "fetched voices come first");
        assert!(loaded.find("Ioana").is_some(), "built-in Flux voices are still there");
        assert!(!loaded.is_stale(1500, 1000));
        assert!(loaded.is_stale(2000, 1000));
        // A file for another backend under this name is ignored.
        std::fs::copy(
            VoiceCatalog::cache_path(dir.path(), "deepgram"),
            VoiceCatalog::cache_path(dir.path(), "cartesia"),
        )
        .unwrap();
        assert!(VoiceCatalog::load_cached(dir.path(), "cartesia").is_none());
    }
}
