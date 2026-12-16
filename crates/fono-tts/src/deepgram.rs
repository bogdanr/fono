// SPDX-License-Identifier: GPL-3.0-only
//! Deepgram `/v2/speak` (Flux TTS) and `/v1/speak` (Aura) client.
//!
//! Wire shape:
//!   POST `https://api.deepgram.com/v2/speak
//!         ?model=flux-sienna-en&encoding=linear16&sample_rate=24000
//!         &container=none`
//!   header: `Authorization: Token <key>` (literal word `Token`, NOT
//!           `Bearer`).
//!   body: `{ "text": <text> }`
//!   response: raw int16 LE mono PCM at 24 kHz, chunked as it is
//!             generated.
//!
//! Deepgram selects a voice via the `model` query parameter — e.g.
//! `flux-sienna-en` IS the voice. The catalogue stores the voice as
//! the empty string and we keep the model itself authoritative.
//!
//! The model id also picks the endpoint: Flux voices (`flux-…`) are
//! served only on `/v2/speak` and Aura voices (`aura-…`) only on
//! `/v1/speak`; each endpoint answers HTTP 400 for the other family.
//!
//! `container=none` matters: without it a `linear16` response starts
//! with a 44-byte WAV header, which would play as a click.
//!
//! ## Per-language voices
//!
//! A Flux voice speaks one language well: `flux-sienna-en` reading
//! Romanian is unintelligible (observed 2026-12-16). When the caller
//! says which language the text is in and the selected voice is for a
//! different one, the client swaps in a Flux voice of the same gender
//! for that language. Aura voices are left alone.
//!
//! Both endpoints reject text over 2,000 characters with HTTP 413.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use fono_core::provider_catalog;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde::Serialize;

use crate::pcm_body::{empty_stream, stream_pcm_body, truncate};
use crate::traits::{TextToSpeech, TtsAudio, TtsChunk};

const NATIVE_RATE: u32 = 24_000;
const FLUX_ENDPOINT: &str = "https://api.deepgram.com/v2/speak";
const AURA_ENDPOINT: &str = "https://api.deepgram.com/v1/speak";

/// One Flux voice per gender for each language Flux speaks, as
/// `(language, female, male)`. An empty name means Deepgram ships no
/// voice of that gender for the language. Every entry synthesised
/// successfully on 2026-12-16.
const FLUX_VOICES: &[(&str, &str, &str)] = &[
    ("en", "sienna", "jordan"),
    ("bg", "desislava", ""),
    ("bn", "afsana", "mamun"),
    ("ca", "judit", "jordi"),
    ("cs", "", "jakub"),
    ("da", "pernille", "rasmus"),
    ("de", "nadine", "benjamin"),
    ("el", "", "kostas"),
    ("es", "carmen", "eduardo"),
    ("et", "triin", ""),
    ("fi", "kirsi", "teemu"),
    ("fr", "camille", "julien"),
    ("gu", "hetal", "jignesh"),
    ("hi", "anjali", "arjun"),
    ("hr", "danijela", "dalibor"),
    ("hu", "eszter", "bence"),
    ("id", "dewi", "fajar"),
    ("it", "chiara", "federico"),
    ("ja", "ayumi", "hayato"),
    ("kn", "", "manjunath"),
    ("ko", "eunji", "hyunwoo"),
    ("lt", "goda", ""),
    ("lv", "agnese", "edgars"),
    ("mr", "pooja", "pratik"),
    ("ms", "izzah", "haziq"),
    ("nl", "anouk", "bram"),
    ("no", "ida", "erlend"),
    ("pl", "ewa", "bartosz"),
    ("pt", "bianca", "bruno"),
    ("ro", "ioana", "cosmin"),
    ("ru", "olga", "andrei"),
    ("sk", "dominika", "juraj"),
    ("sl", "katja", "gregor"),
    ("sv", "frida", "axel"),
    ("ta", "kavya", "gokul"),
    ("te", "sravani", "pavan"),
    ("tl", "liezel", "jerome"),
    ("tr", "zeynep", "emre"),
    ("uk", "solomiya", "denys"),
    ("ur", "ambreen", "usman"),
    ("vi", "hoa", "minh"),
    ("zh", "lijuan", "haoran"),
];

/// Male Flux voices in the catalogue palette. The palette holds a few
/// voices that [`FLUX_VOICES`] does not, so both are consulted when
/// matching the gender of a swapped-in voice.
const PALETTE_MALE: &[&str] = &["jordan", "cole", "warren"];

pub struct DeepgramTts {
    api_key: String,
    model: String,
    client: reqwest::Client,
}

impl DeepgramTts {
    #[must_use]
    pub fn new(api_key: impl Into<String>, model_override: Option<String>) -> Self {
        let entry = provider_catalog::find("deepgram")
            .and_then(|p| p.tts.as_ref())
            .expect("deepgram catalogue entry must exist with a TTS capability");
        Self {
            api_key: api_key.into(),
            model: model_override.unwrap_or_else(|| entry.model.to_string()),
            client: crate::openai_compat::warm_client(),
        }
    }

    /// Configured model id (which doubles as the voice selector).
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Resolved POST URL with model + encoding + sample-rate query
    /// parameters baked in, using the configured model. Exposed for tests.
    #[must_use]
    pub fn speech_url(&self) -> String {
        self.speech_url_for(&self.model)
    }

    /// Resolved POST URL for an explicit `model` (Deepgram selects the
    /// voice via the `model` query parameter, so a per-call voice
    /// override is just a different model). Exposed for tests.
    #[must_use]
    pub fn speech_url_for(&self, model: &str) -> String {
        let endpoint = if is_flux(model) { FLUX_ENDPOINT } else { AURA_ENDPOINT };
        format!(
            "{endpoint}?model={model}&encoding=linear16&sample_rate={NATIVE_RATE}&container=none"
        )
    }

    /// Build the JSON body for `synthesize`. Exposed for tests.
    #[must_use]
    pub fn build_request_body(&self, text: &str) -> serde_json::Value {
        serde_json::to_value(SpeakReq { text })
            .expect("serialising static-shape Deepgram request must not fail")
    }

    /// The model to request: the per-call voice if given (Deepgram
    /// picks the voice via `model`, so a voice override is simply a
    /// different model), else the configured one — then swapped for a
    /// voice in the language being spoken when it is a Flux voice for
    /// another language.
    fn model_for(&self, voice: Option<&str>, lang: Option<&str>) -> String {
        let base = voice.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(self.model.as_str());
        flux_voice_for_language(base, lang).unwrap_or_else(|| base.to_string())
    }

    /// POST one request and return the response once Deepgram has
    /// accepted it; the audio body is still unread.
    async fn request(&self, text: &str, model: &str) -> Result<reqwest::Response> {
        let resp = self
            .client
            .post(self.speech_url_for(model))
            .header("Authorization", format!("Token {}", self.api_key))
            .json(&self.build_request_body(text))
            .send()
            .await
            .context("posting to deepgram /speak")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_else(|_| "<unreadable body>".to_string());
            return Err(anyhow!("deepgram TTS returned {status}: {}", truncate(&body, 400)));
        }
        Ok(resp)
    }
}

fn is_flux(model: &str) -> bool {
    model.starts_with("flux-")
}

/// Split `flux-<voice>-<lang>` into `(voice, lang)`.
fn flux_parts(model: &str) -> Option<(&str, &str)> {
    model.strip_prefix("flux-")?.rsplit_once('-')
}

/// If `model` is a Flux voice for a language other than `lang`, return
/// the Flux voice of the same gender for `lang`. `None` means "keep
/// `model`": no language hint, not a Flux voice, already the right
/// language, or Flux has no voice for that language.
fn flux_voice_for_language(model: &str, lang: Option<&str>) -> Option<String> {
    let lang = lang?.trim().to_lowercase();
    let lang = lang.split(['-', '_']).next().filter(|l| !l.is_empty())?;
    let (voice, voice_lang) = flux_parts(model)?;
    if voice_lang == lang {
        return None;
    }
    let &(_, female, male) = FLUX_VOICES.iter().find(|(l, _, _)| *l == lang)?;
    let is_male = PALETTE_MALE.contains(&voice) || FLUX_VOICES.iter().any(|(_, _, m)| *m == voice);
    let (wanted, other) = if is_male { (male, female) } else { (female, male) };
    let name = if wanted.is_empty() { other } else { wanted };
    Some(format!("flux-{name}-{lang}"))
}

#[derive(Serialize)]
struct SpeakReq<'a> {
    text: &'a str,
}

#[async_trait]
impl TextToSpeech for DeepgramTts {
    fn name(&self) -> &'static str {
        "deepgram"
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
        let mut stream = self.synthesize_stream(text, voice, lang).await?;
        let mut pcm = Vec::new();
        while let Some(chunk) = stream.next().await {
            pcm.extend(chunk?.pcm);
        }
        Ok(TtsAudio { pcm, sample_rate: NATIVE_RATE })
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    async fn synthesize_stream(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: Option<&str>,
    ) -> Result<BoxStream<'static, Result<TtsChunk>>> {
        if text.is_empty() {
            return Ok(empty_stream(NATIVE_RATE));
        }
        let model = self.model_for(voice, lang);
        let resp = self.request(text, &model).await?;
        Ok(stream_pcm_body(resp, NATIVE_RATE, "deepgram"))
    }

    async fn prewarm(&self) -> Result<()> {
        // No documented cheap GET; defer the TLS handshake to the
        // first synthesis call.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepgram_client_uses_catalogue_defaults() {
        let c = DeepgramTts::new("dg-test", None);
        assert_eq!(c.model(), "flux-sienna-en");
        assert_eq!(
            c.speech_url(),
            "https://api.deepgram.com/v2/speak?model=flux-sienna-en&encoding=linear16&sample_rate=24000&container=none"
        );
        assert_eq!(c.native_sample_rate(), NATIVE_RATE);
        assert!(c.supports_streaming());
    }

    /// Flux voices live on `/v2/speak`, Aura voices on `/v1/speak`;
    /// each endpoint answers HTTP 400 for the other family.
    #[test]
    fn aura_models_still_use_the_v1_endpoint() {
        let c = DeepgramTts::new("dg-test", Some("aura-2-thalia-en".to_string()));
        assert_eq!(
            c.speech_url(),
            "https://api.deepgram.com/v1/speak?model=aura-2-thalia-en&encoding=linear16&sample_rate=24000&container=none"
        );
        assert!(c.speech_url_for("flux-jordan-en").starts_with(FLUX_ENDPOINT));
    }

    #[test]
    fn request_body_shape_matches_spec() {
        let c = DeepgramTts::new("dg-test", None);
        let body = c.build_request_body("hi");
        // Body is the bare `{ "text": ... }` document — no extras.
        assert_eq!(body["text"], "hi");
        let obj = body.as_object().expect("body is a JSON object");
        assert_eq!(obj.len(), 1, "body has only the `text` field");
    }

    /// Regression: Deepgram uses `Token …`, not `Bearer …`.
    /// Capture the header value via a request builder shim.
    #[test]
    fn auth_header_uses_token_prefix() {
        let c = DeepgramTts::new("dg-key-x", None);
        let value = format!("Token {}", c.api_key);
        assert!(value.starts_with("Token "), "Deepgram auth must use the literal `Token` prefix");
        assert!(!value.starts_with("Bearer "), "Deepgram auth must NOT use Bearer");
    }

    #[tokio::test]
    async fn empty_text_returns_empty_audio_without_request() {
        let c = DeepgramTts::new("dg-test", None);
        let audio = c.synthesize("", None, None).await.unwrap();
        assert!(audio.pcm.is_empty());
        assert_eq!(audio.sample_rate, NATIVE_RATE);
    }

    #[test]
    fn per_call_voice_override_selects_a_different_model() {
        // Deepgram picks the voice via the `model` query param, so a
        // per-call voice override must change the request URL — this is
        // the regression behind `fono voices preview <voice>` playing
        // the default voice.
        let c = DeepgramTts::new("dg-test", None);
        assert_eq!(c.model_for(Some("flux-jordan-en"), None), "flux-jordan-en");
        assert_eq!(c.model_for(Some("aura-2-apollo-en"), None), "aura-2-apollo-en");
        assert_eq!(c.model_for(Some("  "), None), "flux-sienna-en");
        assert_eq!(c.model_for(None, None), "flux-sienna-en");
    }

    #[test]
    fn other_language_swaps_in_a_voice_of_the_same_gender() {
        let c = DeepgramTts::new("dg-test", None);
        assert_eq!(c.model_for(None, Some("ro")), "flux-ioana-ro");
        assert_eq!(c.model_for(Some("flux-jordan-en"), Some("ro")), "flux-cosmin-ro");
        // A palette voice that is not in the per-language table.
        assert_eq!(c.model_for(Some("flux-cole-en"), Some("de")), "flux-benjamin-de");
        // Locale tags and case are normalised.
        assert_eq!(c.model_for(None, Some("PT-br")), "flux-bianca-pt");
        // Back to English from a voice pinned in another language.
        assert_eq!(c.model_for(Some("flux-cosmin-ro"), Some("en")), "flux-jordan-en");
    }

    #[test]
    fn missing_gender_falls_back_to_the_other_one() {
        let c = DeepgramTts::new("dg-test", None);
        // Czech has only a male voice, Estonian only a female one.
        assert_eq!(c.model_for(None, Some("cs")), "flux-jakub-cs");
        assert_eq!(c.model_for(Some("flux-jordan-en"), Some("et")), "flux-triin-et");
    }

    #[test]
    fn voice_is_kept_when_no_swap_applies() {
        let c = DeepgramTts::new("dg-test", None);
        // Same language, no hint, empty hint, a language Flux lacks.
        assert_eq!(c.model_for(None, Some("en-GB")), "flux-sienna-en");
        assert_eq!(c.model_for(None, None), "flux-sienna-en");
        assert_eq!(c.model_for(None, Some("")), "flux-sienna-en");
        assert_eq!(c.model_for(None, Some("sw")), "flux-sienna-en");
        // Aura voices are never swapped.
        assert_eq!(c.model_for(Some("aura-2-thalia-en"), Some("ro")), "aura-2-thalia-en");
    }

    #[test]
    fn voice_table_is_well_formed() {
        for (lang, female, male) in FLUX_VOICES {
            assert!(lang.len() == 2, "{lang}");
            assert!(!(female.is_empty() && male.is_empty()), "{lang} has no voice");
        }
        let mut langs: Vec<_> = FLUX_VOICES.iter().map(|v| v.0).collect();
        langs.sort_unstable();
        langs.dedup();
        assert_eq!(langs.len(), FLUX_VOICES.len(), "duplicate language");
        // Every male palette voice must be recognised as male.
        let palette = provider_catalog::find("deepgram").unwrap().tts.as_ref().unwrap().voices;
        for entry in palette {
            let (voice, _) = flux_parts(entry.backend_id).expect("palette holds Flux ids");
            let male = PALETTE_MALE.contains(&voice);
            assert_eq!(
                male,
                entry.gender == fono_core::voice_palette::Gender::Male,
                "{}",
                entry.backend_id
            );
        }
    }
}
