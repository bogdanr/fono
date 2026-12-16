// SPDX-License-Identifier: GPL-3.0-only
//! Cartesia `/tts/bytes` client.
//!
//! Wire shape:
//!   POST `https://api.cartesia.ai/tts/bytes`
//!   header: `X-Api-Key: <key>`
//!   header: `Cartesia-Version: <YYYY-MM-DD>` (required; the API
//!           rejects requests without it with HTTP 400)
//!   body: `{ "model_id": "sonic-3.6", "transcript": <text>,
//!           "voice": { "mode": "id", "id": <voice_id> },
//!           "output_format": { "container": "raw",
//!                              "encoding": "pcm_s16le",
//!                              "sample_rate": 24000 },
//!           "language": "en" }`
//!   response: raw int16 LE mono PCM at 24 kHz.
//!
//! ## Regional reading conventions
//!
//! Sonic 3.6 accepts a regional code such as `en-GB` in `language`
//! and then reads dates, times and numbers the local way ("05/04/2026"
//! is the fifth of April in `en-GB` and May fourth in `en`). When the
//! caller's hint or an entry in `general.languages` carries a region,
//! that region goes on the wire. A region Cartesia does not know is
//! rejected with HTTP 400; the request is then repeated with the bare
//! language code.
//!
//! ## Per-language voice routing
//!
//! Each language the user listed in `general.languages` gets its own
//! native voice, looked up lazily via `GET /voices?language=<code>
//! &limit=1` the first time we need to synthesise in that language.
//! The result — `Some(voice_id)` or `None` (negative cache) — lives
//! in [`tokio::sync::Mutex<HashMap>`] for the process lifetime, so
//! every subsequent synth pays no extra HTTP.
//!
//! At synth time the caller passes the language detected by STT (see
//! `fono/src/assistant.rs`). We honour that hint: a Romanian utterance
//! gets a Romanian voice with `language = "ro"` on the wire (native
//! quality); an English utterance from the same multilingual user
//! gets a *separate*, English voice with `language = "en"` (also
//! native — Cartesia's catalogue has dedicated English voices that
//! sound better than a Romanian voice forced to read English).
//!
//! Resolution order: explicit `tts.voice` config pin wins over
//! everything; else the per-call `lang` hint drives the per-language
//! lookup; else the first non-English entry in `general.languages`;
//! else the English fallback voice from the catalogue. Any failure
//! (network, auth, no voices for that language, or model rejection
//! via the `language_not_supported` retry path) silently falls back
//! to the English fallback voice — TTS never errors out *because* of
//! voice routing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use fono_core::provider_catalog;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::traits::{TextToSpeech, TtsAudio};

const NATIVE_RATE: u32 = 24_000;
const ENDPOINT: &str = "https://api.cartesia.ai/tts/bytes";
const VOICES_ENDPOINT: &str = "https://api.cartesia.ai/voices";
/// Pinned Cartesia API version. The server requires this header in
/// `YYYY-MM-DD` form on every request; without it the API responds
/// with HTTP 400 (`Cartesia-Version header is required …`). We pin
/// a known-good date rather than tracking `latest` so wire-shape
/// changes never break Fono silently. Matches the date the wizard's
/// key-validation probe sends.
const API_VERSION: &str = "2026-08-14";

pub struct CartesiaTts {
    api_key: String,
    model: String,
    /// English / fallback voice id. Comes from the provider catalogue
    /// (`Sonic English Female`) unless the user pinned one explicitly.
    fallback_voice_id: String,
    /// Lower-case BCP-47 alpha-2 codes the user configured, minus
    /// English / locale-tagged English (e.g. `["ro", "no"]` for a
    /// user who has `languages = ["en", "ro", "no"]`). Drives prewarm
    /// and provides the default language when the caller doesn't pass
    /// a per-call `lang` hint.
    user_languages: Vec<String>,
    /// Regional codes the user configured, keyed by bare language
    /// (`"en" -> "en-GB"`, `"pt" -> "pt-BR"`). English is kept here even
    /// though `user_languages` drops it. The first region listed for a
    /// language wins.
    user_locales: HashMap<String, String>,
    /// Set the first time Cartesia rejects a regional code. From then
    /// on only bare language codes are sent, so no later synthesis pays
    /// for the failed round-trip again.
    locale_rejected: AtomicBool,
    /// True when the user pinned `tts.voice` explicitly — the factory
    /// promotes that into `fallback_voice_id` and we then skip
    /// language-based lookup entirely (user override always wins).
    voice_pinned: bool,
    /// `lang_code -> Some(voice_id)` (positive cache) or `None`
    /// (negative cache; lookup failed once, don't retry this
    /// session). Populated lazily by [`Self::resolve_for_lang`] or
    /// eagerly by [`Self::prewarm`].
    voice_cache: Mutex<HashMap<String, Option<String>>>,
    /// Set the first time the model rejects the language as unsupported
    /// for our resolved language. Subsequent synth calls short-circuit
    /// to the English fallback so we never re-pay the failed
    /// round-trip latency for the rest of the process lifetime.
    sonic_rejected_language: AtomicBool,
    client: reqwest::Client,
}

impl CartesiaTts {
    /// Build a client using the catalogue defaults for model / voice.
    ///
    /// `languages` is the full `general.languages` slice. The
    /// constructor normalises it: lowercases, strips locale tails
    /// (`pt-BR` → `pt`), drops English / empty entries, and dedupes.
    #[must_use]
    pub fn new(
        api_key: impl Into<String>,
        model_override: Option<String>,
        voice_override: Option<String>,
        languages: &[String],
    ) -> Self {
        let entry = provider_catalog::find("cartesia")
            .and_then(|p| p.tts.as_ref())
            .expect("cartesia catalogue entry must exist with a TTS capability");
        let voice_pinned = voice_override.is_some();
        let normalised = normalise_languages(languages);
        Self {
            api_key: api_key.into(),
            model: model_override.unwrap_or_else(|| entry.model.to_string()),
            fallback_voice_id: voice_override.unwrap_or_else(|| entry.default_voice.to_string()),
            user_languages: normalised,
            user_locales: configured_locales(languages),
            locale_rejected: AtomicBool::new(false),
            voice_pinned,
            voice_cache: Mutex::new(HashMap::new()),
            sonic_rejected_language: AtomicBool::new(false),
            client: crate::openai_compat::warm_client(),
        }
    }

    /// Configured model id. Exposed for tests.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Fallback voice id (English / user pin). Exposed for tests.
    #[must_use]
    pub fn fallback_voice_id(&self) -> &str {
        &self.fallback_voice_id
    }

    /// Normalised non-English user languages. Exposed for tests.
    #[must_use]
    pub fn user_languages(&self) -> &[String] {
        &self.user_languages
    }

    /// Whether `tts.voice` was set to a non-default value (disables
    /// per-language routing). Exposed for tests.
    #[must_use]
    pub const fn voice_pinned(&self) -> bool {
        self.voice_pinned
    }

    /// Endpoint URL. Exposed for tests.
    #[must_use]
    pub const fn endpoint(&self) -> &'static str {
        ENDPOINT
    }

    /// Build the JSON request body. Exposed for tests so request-shape
    /// assertions stay in pure Rust.
    #[must_use]
    pub fn build_request_body(
        &self,
        text: &str,
        voice_id: &str,
        language: &str,
    ) -> serde_json::Value {
        serde_json::to_value(SynthesizeReq {
            model_id: &self.model,
            transcript: text,
            voice: VoiceRef { mode: "id", id: voice_id },
            output_format: OutputFormat {
                container: "raw",
                encoding: "pcm_s16le",
                sample_rate: NATIVE_RATE,
            },
            language,
        })
        .expect("serialising static-shape Cartesia request must not fail")
    }

    /// Resolve `(voice_id, wire_language)` for the given per-call
    /// language hint. The cache makes the second and subsequent calls
    /// in any given language a no-op. Falls back to the English
    /// catalogue voice on any failure so TTS never errors out *because
    /// of* voice routing.
    async fn resolve_for_lang(&self, lang: Option<&str>) -> (String, String) {
        // Explicit `tts.voice` pin beats language routing entirely.
        // Echo the caller's lang on the wire so the model pronounces
        // correctly with whatever voice the user pinned.
        if self.voice_pinned {
            let wire = effective_lang(lang, &self.user_languages);
            let wire = if wire.is_empty() { "en".to_string() } else { wire };
            return (self.fallback_voice_id.clone(), wire);
        }
        // Model already told us our language is unsupported — bail
        // to English for the rest of the process lifetime.
        if self.sonic_rejected_language.load(Ordering::Relaxed) {
            return (self.fallback_voice_id.clone(), "en".to_string());
        }
        let target = effective_lang(lang, &self.user_languages);
        // English / unknown → use the catalogue's English voice.
        if target.is_empty() || target == "en" {
            return (self.fallback_voice_id.clone(), "en".to_string());
        }
        // Cache lookup.
        {
            let cache = self.voice_cache.lock().await;
            if let Some(slot) = cache.get(&target) {
                return slot.as_ref().map_or_else(
                    || (self.fallback_voice_id.clone(), "en".to_string()),
                    |id| (id.clone(), target.clone()),
                );
            }
        }
        // Miss — fetch and populate.
        let fetched = match self.fetch_voice_for_language(&target).await {
            Ok(Some((id, name))) => {
                tracing::info!(
                    target: "fono::tts::cartesia",
                    language = %target,
                    voice_id = %id,
                    voice_name = %name,
                    "resolved Cartesia voice for language"
                );
                Some(id)
            }
            Ok(None) => {
                tracing::warn!(
                    target: "fono::tts::cartesia",
                    language = %target,
                    "Cartesia returned no public voices for language; falling back to English"
                );
                None
            }
            Err(e) => {
                tracing::warn!(
                    target: "fono::tts::cartesia",
                    language = %target,
                    error = %e,
                    "Cartesia voice lookup failed; falling back to English"
                );
                None
            }
        };
        self.voice_cache.lock().await.insert(target.clone(), fetched.clone());
        fetched
            .map_or_else(|| (self.fallback_voice_id.clone(), "en".to_string()), |id| (id, target))
    }

    /// One-shot `GET /voices?language=<lang>&limit=20`. Returns
    /// `Ok(Some((id, name)))` when Cartesia has a public voice for
    /// that language, `Ok(None)` when the catalogue is empty for the
    /// language, `Err(_)` for network / auth / parse failures. The
    /// `name` is surfaced so the caller can log which catalogue voice
    /// won the ranker — useful when a user reports "it doesn't sound
    /// native" and we need to confirm what got picked.
    async fn fetch_voice_for_language(&self, lang: &str) -> Result<Option<(String, String)>> {
        let resp = self
            .client
            .get(VOICES_ENDPOINT)
            .header("X-Api-Key", &self.api_key)
            .header("Cartesia-Version", API_VERSION)
            .query(&[("language", lang), ("limit", "20")])
            .send()
            .await
            .context("GET cartesia /voices")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_else(|_| "<unreadable body>".to_string());
            return Err(anyhow!("cartesia /voices returned {status}: {}", truncate(&body, 200)));
        }
        let parsed: VoicesPage = resp.json().await.context("decoding cartesia /voices JSON")?;
        Ok(pick_native_voice(lang, &parsed.data))
    }

    /// The `language` value to send for bare code `language`: the
    /// regional form from the caller's hint if it names a region of
    /// that language, else the one the user configured, else the bare
    /// code. Bare only, once Cartesia has rejected a regional code.
    fn wire_language(&self, language: &str, hint: Option<&str>) -> String {
        if self.locale_rejected.load(Ordering::Relaxed) {
            return language.to_string();
        }
        hint.and_then(canonical_locale)
            .filter(|(bare, _)| bare == language)
            .map(|(_, full)| full)
            .or_else(|| self.user_locales.get(language).cloned())
            .unwrap_or_else(|| language.to_string())
    }

    /// Synthesise with the regional form of `language` when one is
    /// known, repeating the request with the bare code if Cartesia
    /// does not accept that region.
    async fn post_localised(
        &self,
        text: &str,
        voice_id: &str,
        language: &str,
        hint: Option<&str>,
    ) -> Result<TtsAudio> {
        let wire = self.wire_language(language, hint);
        match self.post_synthesize(text, voice_id, &wire).await {
            Err(e) if wire != language && is_language_not_supported(&e) => {
                tracing::warn!(
                    target: "fono::tts::cartesia",
                    locale = %wire,
                    "Cartesia rejected the regional code; using bare language codes this session"
                );
                self.locale_rejected.store(true, Ordering::Relaxed);
                self.post_synthesize(text, voice_id, language).await
            }
            other => other,
        }
    }

    /// POST one synth request and decode the PCM body. Factored out
    /// so the retry paths for a rejected language can reuse the exact
    /// same wire shape.
    async fn post_synthesize(
        &self,
        text: &str,
        voice_id: &str,
        language: &str,
    ) -> Result<TtsAudio> {
        let body = self.build_request_body(text, voice_id, language);
        let resp = self
            .client
            .post(ENDPOINT)
            .header("X-Api-Key", &self.api_key)
            .header("Cartesia-Version", API_VERSION)
            .json(&body)
            .send()
            .await
            .context("posting to cartesia /tts/bytes")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_else(|_| "<unreadable body>".to_string());
            return Err(anyhow!("cartesia TTS returned {status}: {}", truncate(&body, 400)));
        }
        let bytes = resp.bytes().await.context("reading cartesia TTS response body")?;
        let pcm = pcm_i16_le_to_f32(&bytes);
        Ok(TtsAudio { pcm, sample_rate: NATIVE_RATE })
    }
}

/// Normalise a raw `general.languages` slice into the bare-code,
/// non-English, deduped list the Cartesia client uses internally.
fn normalise_languages(input: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for code in input {
        let lower = code.trim().to_lowercase();
        if lower.is_empty() {
            continue;
        }
        let bare = lower.split(['-', '_']).next().unwrap_or("").to_string();
        if bare.is_empty() || bare == "en" {
            continue;
        }
        if !out.contains(&bare) {
            out.push(bare);
        }
    }
    out
}

/// Split a language tag into `(bare, regional)` with Cartesia's casing:
/// `"EN_gb"` → `("en", "en-GB")`. `None` when the tag has no region.
fn canonical_locale(tag: &str) -> Option<(String, String)> {
    let mut parts = tag.trim().split(['-', '_']);
    let bare = parts.next().filter(|p| !p.is_empty())?.to_lowercase();
    // Two letters only: a script subtag (`zh-Hans`) is not a region.
    let region = parts.next().filter(|p| p.len() == 2)?.to_uppercase();
    let full = format!("{bare}-{region}");
    Some((bare, full))
}

/// Regional codes in a raw `general.languages` slice, keyed by bare
/// language. The first region listed for a language wins.
fn configured_locales(input: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (bare, full) in input.iter().filter_map(|tag| canonical_locale(tag)) {
        out.entry(bare).or_insert(full);
    }
    out
}

/// Pick the language we should ask Cartesia to render. Prefer the
/// caller's per-call `lang` hint (normalised); else the first
/// configured non-English language; else `""` (which the resolver
/// treats as "English / unknown").
fn effective_lang(lang: Option<&str>, user_languages: &[String]) -> String {
    if let Some(raw) = lang {
        let lower = raw.trim().to_lowercase();
        if !lower.is_empty() {
            let bare = lower.split(['-', '_']).next().unwrap_or("").to_string();
            if !bare.is_empty() {
                return bare;
            }
        }
    }
    user_languages.first().cloned().unwrap_or_default()
}

#[derive(Serialize)]
struct SynthesizeReq<'a> {
    model_id: &'a str,
    transcript: &'a str,
    voice: VoiceRef<'a>,
    output_format: OutputFormat,
    language: &'a str,
}

#[derive(Serialize)]
struct VoiceRef<'a> {
    mode: &'a str,
    id: &'a str,
}

#[derive(Serialize)]
struct OutputFormat {
    container: &'static str,
    encoding: &'static str,
    sample_rate: u32,
}

#[derive(Deserialize)]
struct VoicesPage {
    data: Vec<VoiceSummary>,
}

#[derive(Deserialize)]
struct VoiceSummary {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    is_owner: bool,
}

/// Map an ISO-639-1 language code to its English name. Used to rank
/// `/voices` results: Cartesia's catalogue convention is to put the
/// language name in the display name of native voices ("Romanian
/// Female", "Hindi Adventure", "Mandarin Chinese Woman"), while the
/// multilingual Sonic voices are named after a persona ("Sonic
/// English Female", "Sarah"). Preferring a name match steers us to
/// native voices.
fn lang_english_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "pt" => "Portuguese",
        "it" => "Italian",
        "nl" => "Dutch",
        "pl" => "Polish",
        "ru" => "Russian",
        "tr" => "Turkish",
        "zh" => "Chinese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "hi" => "Hindi",
        "ar" => "Arabic",
        "ro" => "Romanian",
        "no" => "Norwegian",
        "sv" => "Swedish",
        "da" => "Danish",
        "fi" => "Finnish",
        "cs" => "Czech",
        "hu" => "Hungarian",
        "el" => "Greek",
        "he" => "Hebrew",
        "id" => "Indonesian",
        "th" => "Thai",
        "vi" => "Vietnamese",
        "uk" => "Ukrainian",
        "bg" => "Bulgarian",
        "ca" => "Catalan",
        "hr" => "Croatian",
        "sk" => "Slovak",
        "sl" => "Slovenian",
        "ms" => "Malay",
        "ta" => "Tamil",
        "te" => "Telugu",
        _ => return None,
    })
}

/// Rank `/voices` results to prefer a true native voice over a
/// multilingual catch-all. Cartesia returns voices that *can* speak
/// the requested language, which includes their multilingual Sonic
/// voices (essentially English voices with a polyglot model). Those
/// sound like "an English voice that can also speak X". We score:
///
/// - `+10` if the voice display name contains the English language
///   name (e.g. "Romanian Female") — strongest signal Cartesia
///   catalogued it as a native voice.
/// - `+5` if the description mentions the language.
/// - `+1` if `is_owner == false` (Cartesia-curated, not user-uploaded).
///
/// Tie-break by original Cartesia ordering. If we have no English name
/// for the language (i.e. it isn't in our static table), fall back to
/// the first result — the catalogue might still return something
/// usable.
fn pick_native_voice(lang: &str, voices: &[VoiceSummary]) -> Option<(String, String)> {
    if voices.is_empty() {
        return None;
    }
    let Some(lang_name) = lang_english_name(lang) else {
        return voices.first().map(|v| (v.id.clone(), v.name.clone()));
    };
    let needle = lang_name.to_lowercase();
    let (mut best_idx, mut best_score) = (0usize, i32::MIN);
    for (idx, v) in voices.iter().enumerate() {
        let mut score: i32 = 0;
        if v.name.to_lowercase().contains(&needle) {
            score += 10;
        }
        if v.description.to_lowercase().contains(&needle) {
            score += 5;
        }
        if !v.is_owner {
            score += 1;
        }
        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
    }
    let chosen = &voices[best_idx];
    Some((chosen.id.clone(), chosen.name.clone()))
}

#[async_trait]
impl TextToSpeech for CartesiaTts {
    fn name(&self) -> &'static str {
        "cartesia"
    }

    fn native_sample_rate(&self) -> u32 {
        NATIVE_RATE
    }

    async fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: Option<&str>,
    ) -> Result<TtsAudio> {
        if text.is_empty() {
            return Ok(TtsAudio { pcm: Vec::new(), sample_rate: NATIVE_RATE });
        }
        // Per-call voice override wins; otherwise consult the
        // per-language cache.
        let (voice_id, language) = if let Some(v) = voice {
            let wire = effective_lang(lang, &self.user_languages);
            let wire = if wire.is_empty() { "en".to_string() } else { wire };
            (v.to_string(), wire)
        } else {
            self.resolve_for_lang(lang).await
        };
        match self.post_localised(text, &voice_id, &language, lang).await {
            Ok(audio) => Ok(audio),
            Err(e) => {
                // Sonic supports a broad but finite set of
                // languages; if Cartesia's voice catalogue drifts
                // ahead and returns a voice in a language the model
                // itself doesn't accept, retry once with the English
                // fallback and remember the rejection so future calls
                // don't re-pay the failed round-trip. Any other
                // 4xx/5xx bubbles up unchanged.
                let already_english = voice_id == self.fallback_voice_id && language == "en";
                if !already_english && is_language_not_supported(&e) {
                    tracing::warn!(
                        target: "fono::tts::cartesia",
                        language = %language,
                        "Cartesia model rejected language; falling back to English for this session"
                    );
                    self.sonic_rejected_language.store(true, Ordering::Relaxed);
                    self.post_localised(text, &self.fallback_voice_id, "en", None).await
                } else {
                    Err(e)
                }
            }
        }
    }

    async fn prewarm(&self) -> Result<()> {
        // Pre-resolve a native voice for every non-English language
        // the user has configured. Off the hot path; errors are
        // non-fatal — `resolve_for_lang` records a negative cache
        // entry on failure so the first synth in that language
        // doesn't re-fire the failed lookup.
        tracing::info!(
            target: "fono::tts::cartesia",
            languages = ?self.user_languages,
            voice_pinned = self.voice_pinned,
            "Cartesia TTS prewarm starting"
        );
        if !self.voice_pinned {
            for lang in &self.user_languages {
                let _ = self.resolve_for_lang(Some(lang)).await;
            }
        }
        Ok(())
    }
}

/// Whether Cartesia refused the request because of its language. Two
/// shapes exist, both HTTP 400. Cartesia now answers
/// `{"error_code":null,"message":"Your request was invalid:
/// unsupported language 'xx'. …"}` (observed 2026-12-16 on API versions
/// 2026-03-01 and 2026-08-14; `unsupported locale` when the code was
/// sent in the `locale` field). It used to answer
/// `{"error_code":"language_not_supported", …}`.
fn is_language_not_supported(err: &anyhow::Error) -> bool {
    let s = format!("{err:#}");
    s.contains("language_not_supported")
        || s.contains("unsupported language")
        || s.contains("unsupported locale")
}

fn pcm_i16_le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32767.0)
        .collect()
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut out = s[..max].to_string();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartesia_client_uses_catalogue_defaults() {
        let c = CartesiaTts::new("ck-test", None, None, &[]);
        assert_eq!(c.model(), "sonic-3.6");
        assert_eq!(c.fallback_voice_id(), "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert!(c.user_languages().is_empty());
        assert_eq!(c.endpoint(), "https://api.cartesia.ai/tts/bytes");
        assert_eq!(c.native_sample_rate(), NATIVE_RATE);
    }

    /// Inspect the JSON body without making a live request. Locks in
    /// the exact wire shape required by `/tts/bytes`.
    #[test]
    fn request_body_shape_matches_spec() {
        let c = CartesiaTts::new("ck-test", None, None, &[]);
        let body =
            c.build_request_body("hello world", "a0e99841-438c-4a64-b679-ae501e7d6091", "en");
        assert_eq!(body["model_id"], "sonic-3.6");
        assert_eq!(body["transcript"], "hello world");
        assert_eq!(body["voice"]["mode"], "id");
        assert_eq!(body["voice"]["id"], "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(body["output_format"]["container"], "raw");
        assert_eq!(body["output_format"]["encoding"], "pcm_s16le");
        assert_eq!(body["output_format"]["sample_rate"], 24_000);
        assert_eq!(body["language"], "en");
    }

    #[tokio::test]
    async fn empty_text_returns_empty_audio_without_request() {
        let c = CartesiaTts::new("ck-test", None, None, &[]);
        let audio = c.synthesize("", None, None).await.unwrap();
        assert!(audio.pcm.is_empty());
        assert_eq!(audio.sample_rate, NATIVE_RATE);
    }

    /// English-only / empty preference → no live lookup; the resolver
    /// returns the catalogue default voice with `"en"`.
    #[tokio::test]
    async fn resolve_english_skips_network() {
        let c = CartesiaTts::new("ck-test", None, None, &[]);
        let (voice, lang) = c.resolve_for_lang(Some("en")).await;
        assert_eq!(voice, "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(lang, "en");
        let (voice2, lang2) = c.resolve_for_lang(None).await;
        assert_eq!(voice2, "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(lang2, "en");
    }

    /// Explicit `tts.voice` config pin beats per-language routing —
    /// the pinned voice is used and no network lookup fires. Wire
    /// `language` echoes the caller's hint so the model pronounces
    /// correctly with that voice.
    #[tokio::test]
    async fn pinned_voice_skips_language_lookup() {
        let c =
            CartesiaTts::new("ck-test", None, Some("custom-uuid".to_string()), &["ro".to_string()]);
        let (voice, lang) = c.resolve_for_lang(Some("ro")).await;
        assert_eq!(voice, "custom-uuid");
        assert_eq!(lang, "ro");
    }

    /// Once the model has rejected the language for this session,
    /// `resolve_for_lang` short-circuits to English without firing
    /// another `/voices` lookup.
    #[tokio::test]
    async fn resolve_short_circuits_after_model_rejection() {
        let c = CartesiaTts::new("ck-test", None, None, &["ro".to_string()]);
        c.sonic_rejected_language.store(true, Ordering::Relaxed);
        let (voice, lang) = c.resolve_for_lang(Some("ro")).await;
        assert_eq!(voice, "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(lang, "en");
    }

    /// Negative cache: a prior failed lookup short-circuits to the
    /// English fallback on the next call rather than re-firing the
    /// failed HTTP.
    #[tokio::test]
    async fn negative_cache_short_circuits_subsequent_lookups() {
        let c = CartesiaTts::new("ck-test", None, None, &["xx".to_string()]);
        c.voice_cache.lock().await.insert("xx".to_string(), None);
        let (voice, lang) = c.resolve_for_lang(Some("xx")).await;
        assert_eq!(voice, "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(lang, "en");
    }

    /// Positive cache: a prior successful lookup short-circuits to
    /// the cached voice on the next call.
    #[tokio::test]
    async fn positive_cache_returns_cached_voice() {
        let c = CartesiaTts::new("ck-test", None, None, &["ro".to_string()]);
        c.voice_cache.lock().await.insert("ro".to_string(), Some("ro-voice-uuid".to_string()));
        let (voice, lang) = c.resolve_for_lang(Some("ro")).await;
        assert_eq!(voice, "ro-voice-uuid");
        assert_eq!(lang, "ro");
    }

    /// English caller on a multilingual user → catalogue English
    /// voice + `"en"` wire (not the cached Romanian voice). This is
    /// the central change: a multilingual user dictating in English
    /// now hears the dedicated English voice, not a Romanian voice
    /// reading English.
    #[tokio::test]
    async fn english_call_on_multilingual_user_uses_english_voice() {
        let c = CartesiaTts::new("ck-test", None, None, &["en".to_string(), "ro".to_string()]);
        c.voice_cache.lock().await.insert("ro".to_string(), Some("ro-voice-uuid".to_string()));
        let (voice, lang) = c.resolve_for_lang(Some("en")).await;
        assert_eq!(voice, "a0e99841-438c-4a64-b679-ae501e7d6091");
        assert_eq!(lang, "en");
    }

    /// No per-call lang hint + multilingual config → use the first
    /// non-English language as the default.
    #[tokio::test]
    async fn none_lang_uses_first_user_language() {
        let c = CartesiaTts::new("ck-test", None, None, &["en".to_string(), "ro".to_string()]);
        c.voice_cache.lock().await.insert("ro".to_string(), Some("ro-voice-uuid".to_string()));
        let (voice, lang) = c.resolve_for_lang(None).await;
        assert_eq!(voice, "ro-voice-uuid");
        assert_eq!(lang, "ro");
    }

    // ---- is_language_not_supported ---------------------------------

    #[test]
    fn detects_language_not_supported_error() {
        let err = anyhow!(
            "cartesia TTS returned 400 Bad Request: \
             {{\"error_code\":\"language_not_supported\",\
             \"message\":\"The language is not supported by this model.\"}}"
        );
        assert!(is_language_not_supported(&err));
    }

    /// The shape Cartesia returns today: no `error_code`.
    #[test]
    fn detects_unsupported_language_message() {
        let err = anyhow!(
            "cartesia TTS returned 400 Bad Request: {{\"error_code\":null,\"message\":\
             \"Your request was invalid: unsupported language 'ro-MD'. See …\"}}"
        );
        assert!(is_language_not_supported(&err));
    }

    // ---- regional codes --------------------------------------------

    #[test]
    fn canonical_locale_normalises_case_and_separator() {
        assert_eq!(canonical_locale("en-GB"), Some(("en".into(), "en-GB".into())));
        assert_eq!(canonical_locale(" EN_gb "), Some(("en".into(), "en-GB".into())));
        assert_eq!(canonical_locale("ro"), None);
        assert_eq!(canonical_locale("ro-"), None);
        assert_eq!(canonical_locale("zh-Hans"), None);
        assert_eq!(canonical_locale(""), None);
    }

    /// A region in `general.languages` reaches the wire, English
    /// included, and the first region listed for a language wins.
    #[test]
    fn configured_region_goes_on_the_wire() {
        let langs = ["en-GB", "ro", "pt-BR", "en-US"].map(String::from);
        let c = CartesiaTts::new("ck-test", None, None, &langs);
        assert_eq!(c.wire_language("en", None), "en-GB");
        assert_eq!(c.wire_language("pt", Some("pt")), "pt-BR");
        assert_eq!(c.wire_language("ro", Some("ro")), "ro");
        assert_eq!(c.wire_language("de", None), "de");
    }

    /// A region on the caller's hint beats the configured one, but
    /// only for the language actually being synthesised.
    #[test]
    fn hint_region_beats_configured_region() {
        let c = CartesiaTts::new("ck-test", None, None, &["en-GB".to_string()]);
        assert_eq!(c.wire_language("en", Some("en-au")), "en-AU");
        // English fallback after a rejected Romanian request: the
        // Romanian hint must not leak onto the English retry.
        assert_eq!(c.wire_language("en", Some("ro-RO")), "en-GB");
    }

    #[test]
    fn rejected_region_falls_back_to_bare_codes() {
        let c = CartesiaTts::new("ck-test", None, None, &["en-GB".to_string()]);
        c.locale_rejected.store(true, Ordering::Relaxed);
        assert_eq!(c.wire_language("en", Some("en-AU")), "en");
    }

    #[test]
    fn ignores_unrelated_errors() {
        let err = anyhow!("cartesia TTS returned 500 Internal Server Error: oops");
        assert!(!is_language_not_supported(&err));
    }

    // ---- normalise_languages ---------------------------------------

    #[test]
    fn normalise_drops_english_and_dedupes() {
        let langs = vec![
            "en".to_string(),
            "EN".to_string(),
            "en-GB".to_string(),
            "ro".to_string(),
            "RO".to_string(),
            "pt-BR".to_string(),
            String::new(),
            "ro".to_string(),
        ];
        assert_eq!(normalise_languages(&langs), vec!["ro".to_string(), "pt".to_string()]);
    }

    #[test]
    fn normalise_empty_returns_empty() {
        assert!(normalise_languages(&[]).is_empty());
    }

    // ---- effective_lang --------------------------------------------

    #[test]
    fn effective_prefers_call_hint() {
        let users = vec!["ro".to_string()];
        assert_eq!(effective_lang(Some("ja"), &users), "ja");
        assert_eq!(effective_lang(Some("pt-BR"), &users), "pt");
        assert_eq!(effective_lang(Some("EN"), &users), "en");
    }

    #[test]
    fn effective_falls_back_to_first_user_language() {
        let users = vec!["ro".to_string(), "no".to_string()];
        assert_eq!(effective_lang(None, &users), "ro");
        assert_eq!(effective_lang(Some(""), &users), "ro");
    }

    #[test]
    fn effective_empty_when_no_signal() {
        assert_eq!(effective_lang(None, &[]), String::new());
    }

    // ---- pick_native_voice -----------------------------------------

    fn v(id: &str, name: &str, description: &str, is_owner: bool) -> VoiceSummary {
        VoiceSummary {
            id: id.to_string(),
            name: name.to_string(),
            description: description.to_string(),
            is_owner,
        }
    }

    /// Name match beats catalogue ordering: when Cartesia returns a
    /// multilingual "Sonic English Female" voice first and a named
    /// "Romanian Female" voice further down, prefer the named one.
    /// This is the central fix for "sounds like an English voice that
    /// can also speak Romanian".
    #[test]
    fn picks_named_native_over_multilingual() {
        let voices = vec![
            v("sonic-en", "Sonic English Female", "Multilingual default voice", false),
            v("ro-fem", "Romanian Female", "Native Romanian speaker", false),
            v("ro-male", "Romanian Male", "Native Romanian speaker", false),
        ];
        assert_eq!(pick_native_voice("ro", &voices).unwrap().0, "ro-fem");
    }

    /// Description match (no name match) still wins over a totally
    /// unrelated multilingual voice.
    #[test]
    fn picks_description_match_when_no_name_match() {
        let voices = vec![
            v("sonic-en", "Sarah", "A friendly American voice", false),
            v("custom", "MyVoice", "Native Hindi speaker with warm tone", false),
        ];
        assert_eq!(pick_native_voice("hi", &voices).unwrap().0, "custom");
    }

    /// Cartesia-curated voices (is_owner=false) edge out user-uploaded
    /// ones when neither has a stronger signal.
    #[test]
    fn prefers_curated_over_user_uploaded() {
        let voices = vec![
            v("user-up", "MyVoice", "tagged ro", true),
            v("curated", "OtherVoice", "tagged ro", false),
        ];
        assert_eq!(pick_native_voice("ro", &voices).unwrap().0, "curated");
    }

    /// Unknown language (not in our static name table) falls back to
    /// Cartesia's first result — we have no signal to rank on.
    #[test]
    fn unknown_language_returns_first() {
        let voices = vec![v("a", "First", "", false), v("b", "Second", "", false)];
        assert_eq!(pick_native_voice("xx", &voices).unwrap().0, "a");
    }

    /// Empty input → `None`.
    #[test]
    fn empty_voices_returns_none() {
        assert!(pick_native_voice("ro", &[]).is_none());
    }

    /// Name match is case-insensitive (catalogue uses Title Case).
    #[test]
    fn name_match_is_case_insensitive() {
        let voices = vec![
            v("sonic-en", "Sonic Multilingual", "", false),
            v("ja-fem", "japanese woman", "", false),
        ];
        assert_eq!(pick_native_voice("ja", &voices).unwrap().0, "ja-fem");
    }
}
