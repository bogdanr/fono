// SPDX-License-Identifier: GPL-3.0-only
//! Text-to-speech trait + Wyoming, OpenAI, and other cloud
//! backends. Mirrors the shape of `fono-stt`: one trait, a factory
//! gated by feature flags, and per-backend modules that talk the
//! provider's wire format and return mono `f32` PCM at the backend's
//! native sample rate.
//!
//! Designed for the **voice assistant** path: callers stream
//! sentence-sized chunks of LLM output through `synthesize()` and feed
//! the resulting `TtsAudio` into `fono-audio::playback` for output.
//! Time-to-first-audio is bounded by the first sentence's synth
//! latency rather than the full LLM completion.

pub mod defaults;
pub mod factory;
pub mod pieces;
pub mod sentence_split;
pub mod streaming;
pub mod traits;

#[cfg(feature = "cartesia")]
pub mod cartesia;
#[cfg(feature = "deepgram")]
pub mod deepgram;
#[cfg(any(
    feature = "openai",
    feature = "groq",
    feature = "openrouter",
    feature = "cartesia",
    feature = "deepgram",
    feature = "elevenlabs",
    feature = "fish",
    feature = "speechmatics"
))]
pub mod discovery;
#[cfg(feature = "elevenlabs")]
pub mod elevenlabs;
#[cfg(feature = "fish")]
pub mod fish;
#[cfg(feature = "gemini")]
pub mod gemini;
#[cfg(any(
    feature = "openai",
    feature = "groq",
    feature = "openrouter",
    feature = "cartesia",
    feature = "deepgram",
    feature = "elevenlabs",
    feature = "fish",
    feature = "gemini"
))]
pub mod openai_compat;
#[cfg(feature = "openai")]
pub mod openai_realtime;
#[cfg(any(feature = "openai", feature = "deepgram", feature = "elevenlabs", feature = "fish"))]
mod pcm_body;
#[cfg(feature = "speechmatics")]
pub mod speechmatics;
#[cfg(feature = "wyoming")]
pub mod wyoming;

#[cfg(feature = "tts-local")]
pub mod english_only_fallback;
#[cfg(feature = "tts-local")]
pub mod espeak;
#[cfg(feature = "tts-local")]
pub mod failover;
#[cfg(feature = "tts-local")]
pub mod kokoro;
#[cfg(feature = "tts-local")]
pub mod local;
#[cfg(feature = "tts-local")]
pub mod local_router;
#[cfg(feature = "tts-local")]
pub mod piper;
#[cfg(feature = "tts-local")]
pub mod supertonic;
#[cfg(feature = "tts-local")]
pub mod voices;

pub use factory::build_tts;
pub use pieces::{synthesize_arriving_text, synthesize_in_pieces, Pieces};
pub use sentence_split::SentenceSplitter;
pub use streaming::{stream_utterance, PcmSink};
pub use traits::{TextToSpeech, TtsAudio, TtsChunk};
