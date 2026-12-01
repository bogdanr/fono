// SPDX-License-Identifier: GPL-3.0-only
//! Local failover for cloud text-to-speech (feature `tts-local`).
//!
//! [`FailoverTts`] wraps a cloud backend. When a synthesis call fails for any
//! reason — rate limit, exhausted quota, rejected key, server error, network —
//! the same text is spoken by a local voice for its language, so the reply is
//! still heard. After a rate limit or a network failure the cloud backend is
//! skipped for [`fono_core::cloud_fallback::COOLDOWN`].
//!
//! Only voices already on disk are used; nothing is downloaded here, because
//! the usual reason to be on this path is that the network is not delivering.
//! With no local voice for the language the cloud error is returned unchanged.
//! There are no config knobs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use fono_core::cloud_fallback::{notify_fell_back, Cooldown};
use fono_core::critical_notify::Stage;
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use tokio::sync::Mutex;

use crate::local_router::{base_lang, detect_base_lang, load_engine};
use crate::traits::{TextToSpeech, TtsAudio, TtsChunk};

/// A cloud [`TextToSpeech`] that redoes failed requests with a local voice.
pub struct FailoverTts {
    primary: Arc<dyn TextToSpeech>,
    /// Where local voice files are cached.
    voices_dir: PathBuf,
    /// Configured `general.languages` as deduped base codes; the first is the
    /// language assumed when the text's own language can't be identified.
    langs: Vec<String>,
    /// Local engines by base language; `None` records that no voice for the
    /// language is on disk, so the lookup isn't repeated on every sentence.
    local: Mutex<HashMap<String, Option<Arc<dyn TextToSpeech>>>>,
    cooldown: Cooldown,
    /// Whether a successful failover raises a desktop notification.
    notify: bool,
}

impl FailoverTts {
    /// Wrap `primary` (a cloud backend). `languages` is `general.languages`.
    #[must_use]
    pub fn new(
        primary: Arc<dyn TextToSpeech>,
        voices_dir: impl Into<PathBuf>,
        languages: &[String],
    ) -> Self {
        let mut langs: Vec<String> = Vec::new();
        for l in languages {
            let b = base_lang(l);
            if !b.is_empty() && !langs.contains(&b) {
                langs.push(b);
            }
        }
        Self {
            primary,
            voices_dir: voices_dir.into(),
            langs,
            local: Mutex::new(HashMap::new()),
            cooldown: Cooldown::new(),
            notify: true,
        }
    }

    /// Fail over without notifying the user. For tests.
    #[must_use]
    pub fn quiet(mut self) -> Self {
        self.notify = false;
        self
    }

    /// The base language to pick a local voice for: the text's own language
    /// when it can be identified, then the caller's hint, then the user's
    /// first configured language, then English.
    fn language_of(&self, text: &str, lang: Option<&str>) -> String {
        detect_base_lang(text, &self.langs)
            .or_else(|| lang.map(str::trim).filter(|l| !l.is_empty()).map(base_lang))
            .or_else(|| self.langs.first().cloned())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "en".to_string())
    }

    /// The local engine for `base`, loaded on first use from the first
    /// catalogue voice for that language whose files are on disk.
    async fn local_engine_for(&self, base: &str) -> Option<Arc<dyn TextToSpeech>> {
        let mut cache = self.local.lock().await;
        if let Some(slot) = cache.get(base) {
            return slot.clone();
        }
        let engine = crate::voices::catalog()
            .unwrap_or_default()
            .iter()
            .filter(|v| v.language == base)
            .find_map(|v| load_engine(&self.voices_dir, v).ok());
        if engine.is_none() {
            tracing::info!(
                target: "fono_tts::failover",
                lang = base,
                "no local voice on disk for this language; cloud errors will not fail over",
            );
        }
        cache.insert(base.to_string(), engine.clone());
        engine
    }

    /// Speak `text` locally, or `None` when no local voice is available or it
    /// fails too.
    async fn speak_locally(&self, text: &str, lang: Option<&str>) -> Option<TtsAudio> {
        let base = self.language_of(text, lang);
        let engine = self.local_engine_for(&base).await?;
        match engine.synthesize(text, None, None).await {
            Ok(audio) => Some(audio),
            Err(e) => {
                tracing::warn!(
                    target: "fono_tts::failover",
                    lang = %base, error = %format!("{e:#}"),
                    "local text-to-speech failover failed too",
                );
                None
            }
        }
    }

    /// Handle a failed cloud call: record it, speak locally, and tell the
    /// user. Returns the cloud error when there is nothing local to use.
    async fn recover(
        &self,
        text: &str,
        lang: Option<&str>,
        primary_err: anyhow::Error,
    ) -> Result<TtsAudio> {
        let err_text = format!("{} TTS: {primary_err:#}", self.primary.name());
        let class = self.cooldown.record_failure(&err_text);
        tracing::warn!(
            target: "fono_tts::failover",
            primary = self.primary.name(),
            error = %err_text,
            "cloud text-to-speech failed; trying the local voice",
        );
        // With nothing local to use, the cloud error is the one to report:
        // it is the one the user can act on.
        let Some(audio) = self.speak_locally(text, lang).await else {
            return Err(primary_err);
        };
        if self.notify {
            notify_fell_back(Stage::Tts, self.primary.name(), class);
        }
        Ok(audio)
    }
}

fn one_chunk(audio: TtsAudio) -> BoxStream<'static, Result<TtsChunk>> {
    let chunk = TtsChunk { pcm: audio.pcm, sample_rate: audio.sample_rate, is_final: true };
    Box::pin(stream::once(async move { Ok(chunk) }))
}

#[async_trait]
impl TextToSpeech for FailoverTts {
    async fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: Option<&str>,
    ) -> Result<TtsAudio> {
        if text.trim().is_empty() {
            return self.primary.synthesize(text, voice, lang).await;
        }
        if self.cooldown.active() {
            if let Some(audio) = self.speak_locally(text, lang).await {
                return Ok(audio);
            }
            return self.primary.synthesize(text, voice, lang).await;
        }
        match self.primary.synthesize(text, voice, lang).await {
            Ok(audio) => Ok(audio),
            Err(e) => self.recover(text, lang, e).await,
        }
    }

    fn supports_streaming(&self) -> bool {
        self.primary.supports_streaming()
    }

    /// Fails over only when the cloud stream errors before its first chunk.
    /// A later error is passed on as it is: part of the sentence has already
    /// played, and speaking it again from the start would repeat it.
    async fn synthesize_stream(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: Option<&str>,
    ) -> Result<BoxStream<'static, Result<TtsChunk>>> {
        if text.trim().is_empty() {
            return self.primary.synthesize_stream(text, voice, lang).await;
        }
        if self.cooldown.active() {
            if let Some(audio) = self.speak_locally(text, lang).await {
                return Ok(one_chunk(audio));
            }
            return self.primary.synthesize_stream(text, voice, lang).await;
        }
        let primary_err = match self.primary.synthesize_stream(text, voice, lang).await {
            Ok(mut chunks) => match chunks.next().await {
                Some(Ok(first)) => {
                    return Ok(Box::pin(stream::once(async move { Ok(first) }).chain(chunks)));
                }
                Some(Err(e)) => e,
                None => return Ok(Box::pin(stream::empty())),
            },
            Err(e) => e,
        };
        self.recover(text, lang, primary_err).await.map(one_chunk)
    }

    fn name(&self) -> &'static str {
        self.primary.name()
    }

    fn native_sample_rate(&self) -> u32 {
        self.primary.native_sample_rate()
    }

    /// Warms the cloud connection only; the local voice loads on the first
    /// failover.
    async fn prewarm(&self) -> Result<()> {
        self.primary.prewarm().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Counts calls; fails with `fail_with`, or returns `samples` samples.
    /// With `stream_error_first` its stream yields that error as first item.
    struct Fake {
        fail_with: Option<&'static str>,
        stream_error_first: bool,
        samples: usize,
        calls: AtomicUsize,
    }

    impl Fake {
        fn new(fail_with: Option<&'static str>, samples: usize) -> Arc<Self> {
            Arc::new(Self {
                fail_with,
                stream_error_first: false,
                samples,
                calls: AtomicUsize::new(0),
            })
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl TextToSpeech for Fake {
        async fn synthesize(
            &self,
            _text: &str,
            _voice: Option<&str>,
            _lang: Option<&str>,
        ) -> Result<TtsAudio> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match self.fail_with {
                Some(msg) => anyhow::bail!(msg),
                None => Ok(TtsAudio { pcm: vec![0.5; self.samples], sample_rate: 24_000 }),
            }
        }
        fn supports_streaming(&self) -> bool {
            self.stream_error_first
        }
        async fn synthesize_stream(
            &self,
            text: &str,
            voice: Option<&str>,
            lang: Option<&str>,
        ) -> Result<BoxStream<'static, Result<TtsChunk>>> {
            if self.stream_error_first {
                self.calls.fetch_add(1, Ordering::Relaxed);
                let e = anyhow::anyhow!("gemini TTS 503 Service Unavailable: overloaded");
                return Ok(Box::pin(stream::once(async move { Err(e) })));
            }
            Ok(one_chunk(self.synthesize(text, voice, lang).await?))
        }
        fn name(&self) -> &'static str {
            "fake-cloud"
        }
        fn native_sample_rate(&self) -> u32 {
            24_000
        }
    }

    const TEXT: &str = "This is a normal English sentence to synthesize.";

    /// A wrapper over `primary` whose voices directory is empty, with `local`
    /// (when given) standing in as the English voice already on disk.
    async fn wrap(primary: Arc<Fake>, local: Option<Arc<Fake>>) -> FailoverTts {
        let dir = std::env::temp_dir().join("fono-tts-failover-test-no-voices");
        let w = FailoverTts::new(primary, dir, &["en".to_string()]).quiet();
        if let Some(l) = local {
            w.local.lock().await.insert("en".to_string(), Some(l as Arc<dyn TextToSpeech>));
        }
        w
    }

    #[tokio::test]
    async fn healthy_cloud_never_touches_local() {
        let (cloud, local) = (Fake::new(None, 1), Fake::new(None, 2));
        let w = wrap(cloud.clone(), Some(local.clone())).await;
        assert_eq!(w.synthesize(TEXT, None, None).await.unwrap().pcm.len(), 1);
        assert_eq!((cloud.calls(), local.calls()), (1, 0));
    }

    #[tokio::test]
    async fn quota_error_fails_over_to_the_local_voice() {
        let cloud = Fake::new(Some("elevenlabs TTS returned 401 Unauthorized: quota_exceeded"), 1);
        let local = Fake::new(None, 2);
        let w = wrap(cloud.clone(), Some(local.clone())).await;
        assert_eq!(w.synthesize(TEXT, None, None).await.unwrap().pcm.len(), 2);
        assert_eq!(w.synthesize(TEXT, None, None).await.unwrap().pcm.len(), 2);
        assert_eq!((cloud.calls(), local.calls()), (2, 2), "no cooldown for this class");
    }

    #[tokio::test]
    async fn rate_limit_skips_the_cloud_during_the_cooldown() {
        let cloud = Fake::new(Some("groq TTS 429 Too Many Requests: slow down"), 1);
        let local = Fake::new(None, 2);
        let w = wrap(cloud.clone(), Some(local.clone())).await;
        assert_eq!(w.synthesize(TEXT, None, None).await.unwrap().pcm.len(), 2);
        assert_eq!(w.synthesize(TEXT, None, None).await.unwrap().pcm.len(), 2);
        assert_eq!((cloud.calls(), local.calls()), (1, 2));
    }

    #[tokio::test]
    async fn no_local_voice_returns_the_cloud_error() {
        let cloud = Fake::new(Some("groq TTS 500 Internal Server Error: oops"), 1);
        let w = wrap(cloud, None).await;
        let err = w.synthesize(TEXT, None, None).await.unwrap_err();
        assert!(format!("{err:#}").contains("500"), "got: {err:#}");
    }

    #[tokio::test]
    async fn stream_failing_before_its_first_chunk_fails_over() {
        let cloud = Arc::new(Fake {
            fail_with: None,
            stream_error_first: true,
            samples: 1,
            calls: AtomicUsize::new(0),
        });
        let local = Fake::new(None, 2);
        let w = wrap(cloud, Some(local.clone())).await;
        let chunks: Vec<_> = w.synthesize_stream(TEXT, None, None).await.unwrap().collect().await;
        assert_eq!(chunks.len(), 1);
        let chunk = chunks.into_iter().next().unwrap().unwrap();
        assert!(chunk.is_final);
        assert_eq!(chunk.pcm.len(), 2);
        assert_eq!(local.calls(), 1);
    }

    #[tokio::test]
    async fn empty_text_goes_to_the_cloud_backend() {
        let (cloud, local) = (Fake::new(None, 1), Fake::new(None, 2));
        let w = wrap(cloud.clone(), Some(local.clone())).await;
        w.synthesize("   ", None, None).await.unwrap();
        assert_eq!((cloud.calls(), local.calls()), (1, 0));
    }
}
