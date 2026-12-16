// SPDX-License-Identifier: GPL-3.0-only
//! Fish Audio `POST /v1/tts` client.
//!
//! Wire shape:
//!   POST `https://api.fish.audio/v1/tts`
//!   header: `Authorization: Bearer <key>`
//!   header: `model: s3-pro-free` (the model is a header, not a body
//!           field; an unknown value is served as `s3-pro`)
//!   body: `{ "text": <text>, "format": "pcm", "sample_rate": 24000,
//!           "reference_id": <voice id>, "language": "ro" }`
//!   response: raw int16 LE mono PCM at the requested rate, chunked as
//!             it is generated.
//!
//! `reference_id` selects a voice from Fish's library and is left out
//! for Fish's default voice. An id that does not exist is HTTP 400
//! `Reference not found`.
//!
//! `language` only tells Fish how to spell out numbers, dates and
//! units; the model detects the spoken language from the text. It is
//! sent when the caller knows the language and left out otherwise.
//!
//! `sample_rate` matters: without it `pcm` comes back at 44.1 kHz.
//!
//! `s3-pro-free` is the same model as `s3-pro` at no charge, under
//! fair-use limits and slower: 0.4 to 1.2 s to the first byte against
//! 0.17 s for `s3-pro`, and it generates at about twice real time
//! against seven times (measured 2026-12-16). `s3-pro` needs API credit
//! and answers HTTP 402 without it. The key needs the `tts:write` scope,
//! which a "Classic" key has; a "Scoped" key without it gets HTTP 403.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use fono_core::provider_catalog;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde::Serialize;

use crate::pcm_body::{empty_stream, stream_pcm_body, truncate};
use crate::traits::{TextToSpeech, TtsAudio, TtsChunk};

const NATIVE_RATE: u32 = 24_000;
const ENDPOINT: &str = "https://api.fish.audio/v1/tts";

pub struct FishTts {
    api_key: String,
    model: String,
    /// Voice id (`reference_id`), or empty for Fish's default voice.
    voice: String,
    client: reqwest::Client,
}

impl FishTts {
    /// Build a client using the catalogue defaults for model / voice,
    /// overridable per field.
    #[must_use]
    pub fn new(
        api_key: impl Into<String>,
        model_override: Option<String>,
        voice_override: Option<String>,
    ) -> Self {
        let entry = provider_catalog::find("fish")
            .and_then(|p| p.tts.as_ref())
            .expect("fish catalogue entry must exist with a TTS capability");
        let non_empty = |s: Option<String>| s.filter(|v| !v.trim().is_empty());
        Self {
            api_key: api_key.into(),
            model: non_empty(model_override).unwrap_or_else(|| entry.model.to_string()),
            voice: non_empty(voice_override).unwrap_or_else(|| entry.default_voice.to_string()),
            client: crate::openai_compat::warm_client(),
        }
    }

    /// Configured model id. Exposed for tests.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Build the JSON body for one utterance. Exposed for tests.
    #[must_use]
    pub fn build_request_body(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: Option<&str>,
    ) -> serde_json::Value {
        serde_json::to_value(SpeakReq {
            text,
            format: "pcm",
            sample_rate: NATIVE_RATE,
            reference_id: non_blank(voice).or_else(|| non_blank(Some(&self.voice))),
            language: non_blank(lang),
        })
        .expect("serialising static-shape Fish Audio request must not fail")
    }
}

/// `None` for a missing or blank value.
fn non_blank(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|v| !v.is_empty())
}

#[derive(Serialize)]
struct SpeakReq<'a> {
    text: &'a str,
    format: &'static str,
    sample_rate: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'a str>,
}

#[async_trait]
impl TextToSpeech for FishTts {
    fn name(&self) -> &'static str {
        "fish"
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
        let resp = self
            .client
            .post(ENDPOINT)
            .bearer_auth(&self.api_key)
            .header("model", &self.model)
            .json(&self.build_request_body(text, voice, lang))
            .send()
            .await
            .context("posting to fish audio /v1/tts")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_else(|_| "<unreadable body>".to_string());
            return Err(anyhow!("fish audio TTS returned {status}: {}", truncate(&body, 400)));
        }
        Ok(stream_pcm_body(resp, NATIVE_RATE, "fish audio"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_uses_catalogue_defaults() {
        let c = FishTts::new("sk-fish-test", None, None);
        assert_eq!(c.model(), "s3-pro-free");
        assert_eq!(c.name(), "fish");
        assert_eq!(c.native_sample_rate(), NATIVE_RATE);
        assert!(c.supports_streaming());
        let c = FishTts::new("k", Some("s3-pro".into()), Some("  ".into()));
        assert_eq!(c.model(), "s3-pro");
    }

    /// The default voice and an unknown language are left out of the
    /// body rather than sent empty.
    #[test]
    fn request_body_omits_what_is_not_set() {
        let c = FishTts::new("k", None, None);
        let body = c.build_request_body("hi", None, None);
        assert_eq!(body["text"], "hi");
        assert_eq!(body["format"], "pcm");
        assert_eq!(body["sample_rate"], 24_000);
        let obj = body.as_object().unwrap();
        assert_eq!(obj.len(), 3, "{body}");
        assert_eq!(c.build_request_body("hi", Some(" "), Some("")).as_object().unwrap().len(), 3);
    }

    #[test]
    fn request_body_carries_voice_and_language() {
        let c = FishTts::new("k", None, Some("configured-voice".into()));
        let body = c.build_request_body("hi", None, Some("ro"));
        assert_eq!(body["reference_id"], "configured-voice");
        assert_eq!(body["language"], "ro");
        // A per-call voice beats the configured one.
        let body = c.build_request_body("hi", Some("per-call"), None);
        assert_eq!(body["reference_id"], "per-call");
        assert!(body.get("language").is_none());
    }

    #[tokio::test]
    async fn empty_text_returns_empty_audio_without_request() {
        let c = FishTts::new("k", None, None);
        let audio = c.synthesize("", None, None).await.unwrap();
        assert!(audio.pcm.is_empty());
        assert_eq!(audio.sample_rate, NATIVE_RATE);
    }
}
