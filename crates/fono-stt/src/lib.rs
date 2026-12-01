// SPDX-License-Identifier: GPL-3.0-only
//! Speech-to-text trait + local (`whisper-rs`, opt-in) and cloud
//! (Groq by default; Deepgram, OpenAI behind feature flags) backends.

pub mod defaults;
pub mod factory;
pub mod lang;
pub mod lang_cache;
pub mod local_fallback;
pub mod rate_limit_notify;
pub mod registry;
pub mod traits;

#[cfg(feature = "streaming")]
pub mod streaming;

#[cfg(feature = "cartesia")]
pub mod cartesia;
#[cfg(feature = "deepgram")]
pub mod deepgram;
#[cfg(all(feature = "deepgram", feature = "streaming"))]
pub mod deepgram_streaming;
#[cfg(feature = "elevenlabs")]
pub mod elevenlabs;
#[cfg(feature = "gemini")]
pub mod gemini;
#[cfg(feature = "groq")]
pub mod groq;
#[cfg(all(feature = "groq", feature = "streaming"))]
pub mod groq_streaming;
#[cfg(feature = "openai")]
pub mod openai;
#[cfg(all(feature = "openai", feature = "streaming"))]
pub mod openai_streaming;
#[cfg(feature = "openrouter")]
pub mod openrouter;
#[cfg(feature = "speechmatics")]
pub mod speechmatics;
#[cfg(feature = "whisper-local")]
pub mod whisper_local;

#[cfg(feature = "wyoming")]
pub mod wyoming;

#[cfg(feature = "streaming")]
pub use factory::build_streaming_stt;
pub use factory::build_stt;
pub use lang::LanguageSelection;
pub use lang_cache::LanguageCache;
pub use registry::{ModelInfo, ModelRegistry, QuantVariant, Quantization, QuantizationPref};
pub use traits::{SpeechToText, TranscribeOptions, Transcription};

#[cfg(feature = "streaming")]
pub use streaming::{
    strip_trailing_hallucinations, LocalAgreement, StreamFrame, StreamingStt, TranscriptUpdate,
    UpdateLane,
};

#[cfg(all(feature = "groq", feature = "streaming"))]
pub use groq_streaming::{GroqRequestFn, GroqRequestFuture, GroqStreaming};

#[cfg(feature = "groq")]
pub use groq::GroqResponse;

#[cfg(all(feature = "openai", feature = "streaming"))]
pub use openai_streaming::OpenAiStreaming;
