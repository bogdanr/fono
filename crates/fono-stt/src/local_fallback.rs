// SPDX-License-Identifier: GPL-3.0-only
//! Local fallback for cloud speech-to-text.
//!
//! [`LocalFallbackStt`] wraps a cloud backend together with a local one whose
//! model is already on disk. When the cloud call fails for any reason — rate
//! limit, server error, network, timeout, rejected key — the same audio is
//! transcribed locally, so a dictation is not lost to a provider outage.
//! After a rate limit or a network failure the cloud backend is skipped for
//! [`fono_core::cloud_fallback::COOLDOWN`].
//!
//! There are no config knobs: the factory adds the wrapper whenever a cloud
//! backend is configured and a local model is present, and never downloads
//! one for the purpose. Only one-shot transcription is covered; streaming
//! backends are built separately and are not wrapped.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use fono_core::cloud_fallback::{notify_fell_back, Cooldown};
use fono_core::critical_notify::Stage;

use crate::traits::{SpeechToText, TranscribeOptions, Transcription};

/// A cloud [`SpeechToText`] that redoes failed requests on a local backend.
pub struct LocalFallbackStt {
    primary: Arc<dyn SpeechToText>,
    local: Arc<dyn SpeechToText>,
    cooldown: Cooldown,
    /// Whether a successful fallback raises a desktop notification.
    notify: bool,
}

impl LocalFallbackStt {
    #[must_use]
    pub fn new(primary: Arc<dyn SpeechToText>, local: Arc<dyn SpeechToText>) -> Self {
        Self { primary, local, cooldown: Cooldown::new(), notify: true }
    }

    /// Fall back without notifying the user. For tests and one-shot tools
    /// that report on their own output.
    #[must_use]
    pub fn quiet(mut self) -> Self {
        self.notify = false;
        self
    }
}

#[async_trait]
impl SpeechToText for LocalFallbackStt {
    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang: Option<&str>,
    ) -> Result<Transcription> {
        let opts =
            TranscribeOptions { lang_override: lang.map(str::to_string), ..Default::default() };
        self.transcribe_with_opts(pcm, sample_rate, &opts).await
    }

    async fn transcribe_with_opts(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        opts: &TranscribeOptions,
    ) -> Result<Transcription> {
        if self.cooldown.active() {
            // The provider failed moments ago. If the local model fails too,
            // give the cloud another chance rather than losing the audio.
            match self.local.transcribe_with_opts(pcm, sample_rate, opts).await {
                Ok(t) => return Ok(t),
                Err(e) => tracing::warn!(
                    target: "fono_stt::local_fallback",
                    error = %format!("{e:#}"),
                    "local speech-to-text failed during the cloud cooldown; trying the cloud",
                ),
            }
            return self.primary.transcribe_with_opts(pcm, sample_rate, opts).await;
        }
        let primary_err = match self.primary.transcribe_with_opts(pcm, sample_rate, opts).await {
            Ok(t) => return Ok(t),
            Err(e) => e,
        };
        let err_text = format!("{} STT: {primary_err:#}", self.primary.name());
        let class = self.cooldown.record_failure(&err_text);
        tracing::warn!(
            target: "fono_stt::local_fallback",
            primary = self.primary.name(),
            error = %err_text,
            "cloud speech-to-text failed; transcribing on this computer",
        );
        match self.local.transcribe_with_opts(pcm, sample_rate, opts).await {
            Ok(t) => {
                if self.notify {
                    notify_fell_back(Stage::Stt, self.primary.name(), class);
                }
                Ok(t)
            }
            Err(local_err) => {
                tracing::warn!(
                    target: "fono_stt::local_fallback",
                    error = %format!("{local_err:#}"),
                    "local speech-to-text fallback failed too",
                );
                // The cloud error is the one the user can act on.
                Err(primary_err)
            }
        }
    }

    fn name(&self) -> &'static str {
        self.primary.name()
    }

    fn supports_streaming(&self) -> bool {
        self.primary.supports_streaming()
    }

    /// Warms the cloud connection only. The local model loads on the first
    /// fallback, so it costs no memory while the cloud is healthy.
    async fn prewarm(&self) -> Result<()> {
        self.primary.prewarm().await
    }

    fn is_local(&self) -> bool {
        self.primary.is_local()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Counts calls and either fails with a fixed message or returns `text`.
    struct Fake {
        name: &'static str,
        fail_with: Option<&'static str>,
        calls: AtomicUsize,
    }

    impl Fake {
        fn ok(name: &'static str) -> Arc<Self> {
            Arc::new(Self { name, fail_with: None, calls: AtomicUsize::new(0) })
        }
        fn failing(name: &'static str, msg: &'static str) -> Arc<Self> {
            Arc::new(Self { name, fail_with: Some(msg), calls: AtomicUsize::new(0) })
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl SpeechToText for Fake {
        async fn transcribe(
            &self,
            _pcm: &[f32],
            _sample_rate: u32,
            _lang: Option<&str>,
        ) -> Result<Transcription> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match self.fail_with {
                Some(msg) => anyhow::bail!(msg),
                None => Ok(Transcription {
                    text: format!("from {}", self.name),
                    language: None,
                    duration_ms: None,
                }),
            }
        }
        fn name(&self) -> &'static str {
            self.name
        }
    }

    const PCM: &[f32] = &[0.0; 16];

    #[tokio::test]
    async fn healthy_cloud_never_touches_local() {
        let (cloud, local) = (Fake::ok("cloud"), Fake::ok("local"));
        let stt = LocalFallbackStt::new(cloud.clone(), local.clone()).quiet();
        assert_eq!(stt.transcribe(PCM, 16_000, None).await.unwrap().text, "from cloud");
        assert_eq!((cloud.calls(), local.calls()), (1, 0));
        assert_eq!(stt.name(), "cloud");
        assert!(!stt.is_local());
    }

    #[tokio::test]
    async fn rate_limit_falls_back_then_skips_the_cloud() {
        let cloud = Fake::failing("cloud", "groq STT 429 Too Many Requests: slow down");
        let local = Fake::ok("local");
        let stt = LocalFallbackStt::new(cloud.clone(), local.clone()).quiet();
        assert_eq!(stt.transcribe(PCM, 16_000, None).await.unwrap().text, "from local");
        assert_eq!((cloud.calls(), local.calls()), (1, 1));
        // Inside the cooldown the cloud is not asked again.
        assert_eq!(stt.transcribe(PCM, 16_000, None).await.unwrap().text, "from local");
        assert_eq!((cloud.calls(), local.calls()), (1, 2));
    }

    #[tokio::test]
    async fn server_error_falls_back_without_a_cooldown() {
        let cloud = Fake::failing("cloud", "groq STT 500 Internal Server Error: oops");
        let local = Fake::ok("local");
        let stt = LocalFallbackStt::new(cloud.clone(), local.clone()).quiet();
        assert_eq!(stt.transcribe(PCM, 16_000, None).await.unwrap().text, "from local");
        assert_eq!(stt.transcribe(PCM, 16_000, None).await.unwrap().text, "from local");
        assert_eq!((cloud.calls(), local.calls()), (2, 2), "the cloud is retried each time");
    }

    #[tokio::test]
    async fn both_failing_reports_the_cloud_error() {
        let cloud = Fake::failing("cloud", "groq STT 401 Unauthorized: bad key");
        let local = Fake::failing("local", "model file is corrupt");
        let stt = LocalFallbackStt::new(cloud, local).quiet();
        let err = stt.transcribe(PCM, 16_000, None).await.unwrap_err();
        assert!(format!("{err:#}").contains("401"), "got: {err:#}");
    }
}
