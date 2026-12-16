// SPDX-License-Identifier: GPL-3.0-only
//! Phase D1 — integration tests for the wizard's primary-cloud-provider
//! collapse (issue #9) and the multi-provider TTS fallout (issue #11).
//!
//! These tests exercise the pure helpers
//! ([`fono::wizard::apply_primary_provider`] and friends) rather than
//! driving `dialoguer` end-to-end, so they run without a TTY.

use fono::wizard::{
    apply_primary_provider, apply_secondary_tts, enable_local_assistant_with_voice,
    seed_primary_secret,
};
use fono_core::config::{Config, LlmBackend, SttBackend, TtsBackend, TtsWyoming};
use fono_core::provider_catalog::find;
use fono_core::Secrets;

/// 1. Primary = OpenAI → STT / LLM / Assistant / TTS all OpenAI, one
///    secret entry covers everything.
#[test]
fn primary_openai_covers_full_stack_with_one_key() {
    let entry = find("openai").expect("openai catalogue entry");
    let mut cfg = Config::default();
    let mut secrets = Secrets::default();

    let inserted = seed_primary_secret(&mut secrets, entry, "sk-test-openai");
    assert!(inserted, "fresh secrets must accept the new key");
    apply_primary_provider(&mut cfg, entry);

    assert_eq!(cfg.stt.backend, SttBackend::OpenAI);
    assert_eq!(cfg.polish.backend, LlmBackend::OpenAI);
    assert!(cfg.polish.enabled);
    assert_eq!(cfg.assistant.backend, LlmBackend::OpenAI);
    assert!(cfg.assistant.enabled);
    assert_eq!(cfg.tts.backend, TtsBackend::OpenAI);

    // Exactly one secrets entry — that's the issue-#9 acceptance shape.
    assert_eq!(secrets.keys.len(), 1);
    assert!(secrets.has_in_file("OPENAI_API_KEY"));

    // Every capability points at the same provider/key_env.
    for ref_env in [
        cfg.stt.cloud.as_ref().map(|c| c.api_key_ref.as_str()),
        Some(cfg.polish.cloud.api_key_ref.as_str()),
        Some(cfg.assistant.cloud.api_key_ref.as_str()),
        cfg.tts.cloud.as_ref().map(|c| c.api_key_ref.as_str()),
    ] {
        assert_eq!(ref_env, Some("OPENAI_API_KEY"));
    }
}

/// 2. Primary = Groq → STT / LLM / Assistant / TTS all Groq. This is
///    the issue #11 acceptance shape: a non-OpenAI primary that can
///    still drive the assistant end-to-end without a second key.
#[test]
fn primary_groq_covers_full_stack_with_one_key() {
    let entry = find("groq").expect("groq catalogue entry");
    let mut cfg = Config::default();
    let mut secrets = Secrets::default();

    assert!(seed_primary_secret(&mut secrets, entry, "gsk-test"));
    apply_primary_provider(&mut cfg, entry);

    assert_eq!(cfg.stt.backend, SttBackend::Groq);
    assert_eq!(cfg.polish.backend, LlmBackend::Groq);
    assert_eq!(cfg.assistant.backend, LlmBackend::Groq);
    assert!(cfg.assistant.enabled);
    assert_eq!(cfg.tts.backend, TtsBackend::Groq);

    assert_eq!(secrets.keys.len(), 1);
    assert!(secrets.has_in_file("GROQ_API_KEY"));
}

/// 3. Primary = Anthropic → LLM + Assistant land on Anthropic; STT and
///    TTS lean on local because Anthropic has no transcription or
///    speech capability (amended design). The user can still opt into a
///    secondary Cartesia TTS, which overrides the local fallback. Two
///    secrets entries total.
#[test]
fn primary_anthropic_secondary_cartesia_tts() {
    let anthropic = find("anthropic").expect("anthropic catalogue entry");
    let cartesia = find("cartesia").expect("cartesia catalogue entry");
    let mut cfg = Config::default();
    let mut secrets = Secrets::default();

    assert!(seed_primary_secret(&mut secrets, anthropic, "sk-ant-test"));
    apply_primary_provider(&mut cfg, anthropic);

    // Anthropic doesn't ship STT or TTS — those slots lean on local.
    assert_eq!(cfg.stt.backend, SttBackend::Local);
    assert_eq!(cfg.polish.backend, LlmBackend::Anthropic);
    assert_eq!(cfg.assistant.backend, LlmBackend::Anthropic);
    assert_eq!(cfg.tts.backend, TtsBackend::Local);

    // User opts into Cartesia TTS as a secondary.
    assert!(seed_primary_secret(&mut secrets, cartesia, "cart-test"));
    apply_secondary_tts(&mut cfg, cartesia);
    assert_eq!(cfg.tts.backend, TtsBackend::Cartesia);
    let cloud = cfg.tts.cloud.as_ref().expect("cartesia tts.cloud set");
    assert_eq!(cloud.api_key_ref, "CARTESIA_API_KEY");
    // No model is written: an empty one follows the provider's default.
    assert_eq!(cloud.model, "");

    // Two distinct key entries — the assistant chat and the TTS each
    // contribute one.
    assert_eq!(secrets.keys.len(), 2);
    assert!(secrets.has_in_file("ANTHROPIC_API_KEY"));
    assert!(secrets.has_in_file("CARTESIA_API_KEY"));
}

/// 4. Re-run with secrets pre-populated → zero new inserts. Each
///    `seed_primary_secret` call reports `false` ("reusing") for an
///    existing key.
#[test]
fn rerun_with_existing_secrets_inserts_nothing() {
    let openai = find("openai").expect("openai catalogue entry");
    let cartesia = find("cartesia").expect("cartesia catalogue entry");

    let mut secrets = Secrets::default();
    secrets.insert("OPENAI_API_KEY", "pre-existing-openai");
    secrets.insert("CARTESIA_API_KEY", "pre-existing-cartesia");
    let before = secrets.keys.len();

    let mut cfg = Config::default();
    let openai_inserted = seed_primary_secret(&mut secrets, openai, "ignored");
    apply_primary_provider(&mut cfg, openai);
    let cartesia_inserted = seed_primary_secret(&mut secrets, cartesia, "ignored");
    apply_secondary_tts(&mut cfg, cartesia);

    assert!(!openai_inserted, "OpenAI key already present → reused");
    assert!(!cartesia_inserted, "Cartesia key already present → reused");
    assert_eq!(secrets.keys.len(), before, "no new inserts on re-run");
    // The pre-existing values are untouched (mock keys above).
    assert_eq!(secrets.keys.get("OPENAI_API_KEY").map(String::as_str), Some("pre-existing-openai"));
    assert_eq!(
        secrets.keys.get("CARTESIA_API_KEY").map(String::as_str),
        Some("pre-existing-cartesia")
    );
    // Cartesia TTS was still applied — the catalogue walk is idempotent.
    assert_eq!(cfg.tts.backend, TtsBackend::Cartesia);
}

/// 5. Primary = Cartesia → STT + TTS land on Cartesia from the single
///    `CARTESIA_API_KEY`. Cartesia ships no polish / assistant
///    capability, so those slots stay at default (local /
///    disabled). Guards against the catalogue's STT model id
///    drifting back to the legacy `sonic-transcribe` literal (the
///    catalogue is the single source of truth for the wizard).
#[test]
fn primary_cartesia_covers_stt_and_tts_with_one_key() {
    let entry = find("cartesia").expect("cartesia catalogue entry");
    let mut cfg = Config::default();
    let mut secrets = Secrets::default();

    assert!(seed_primary_secret(&mut secrets, entry, "cart-test"));
    apply_primary_provider(&mut cfg, entry);

    // STT — Cartesia batch (`POST /stt`) only accepts the
    // `ink-whisper` family; `ink-2` is realtime-only and lives
    // behind a WebSocket endpoint we do not wire. If this assertion fails,
    // `crates/fono-core/src/provider_catalog.rs` has drifted.
    assert_eq!(cfg.stt.backend, SttBackend::Cartesia);
    let stt_cloud = cfg.stt.cloud.as_ref().expect("cartesia stt.cloud set");
    assert_eq!(stt_cloud.api_key_ref, "CARTESIA_API_KEY");
    assert_eq!(stt_cloud.model, "", "no model is written; the default applies");
    assert_eq!(entry.stt.expect("cartesia stt").model, "ink-whisper");

    // TTS comes from the same catalogue entry — one secret covers both.
    assert_eq!(cfg.tts.backend, TtsBackend::Cartesia);
    let tts_cloud = cfg.tts.cloud.as_ref().expect("cartesia tts.cloud set");
    assert_eq!(tts_cloud.api_key_ref, "CARTESIA_API_KEY");

    // Cartesia ships no polish → lean on local (embedded GGUF cleanup,
    // enabled). It ships no assistant → that stays optional/disabled.
    assert!(cfg.polish.enabled);
    assert_eq!(cfg.polish.backend, LlmBackend::Local);
    assert!(!cfg.assistant.enabled);

    assert_eq!(secrets.keys.len(), 1);
    assert!(secrets.has_in_file("CARTESIA_API_KEY"));
}

/// 6. Speech-only primary providers keep their cloud TTS selection when
///    the user accepts the local assistant prompt. This covers the first-run
///    wizard fallout where `enable_local_assistant_with_voice` used to
///    overwrite `[tts].backend` with `local` after the cloud provider walk.
#[test]
fn local_assistant_preserves_elevenlabs_tts() {
    let entry = find("elevenlabs").expect("elevenlabs catalogue entry");
    let mut cfg = Config::default();

    apply_primary_provider(&mut cfg, entry);
    assert_eq!(cfg.stt.backend, SttBackend::ElevenLabs);
    assert_eq!(cfg.tts.backend, TtsBackend::ElevenLabs);
    let before_cloud = cfg.tts.cloud.clone().expect("elevenlabs tts.cloud set");
    let before_voice = cfg.tts.voice.clone();

    enable_local_assistant_with_voice(&mut cfg);

    assert!(cfg.assistant.enabled);
    assert_eq!(cfg.assistant.backend, LlmBackend::Local);
    assert_eq!(cfg.tts.backend, TtsBackend::ElevenLabs);
    assert_eq!(cfg.tts.cloud.as_ref(), Some(&before_cloud));
    assert_eq!(cfg.tts.voice, before_voice);
}

/// 7. Same regression guard for another speech-only cloud provider: Cartesia
///    has STT + TTS but no assistant backend, so it follows the same wizard
///    path as ElevenLabs.
#[test]
fn local_assistant_preserves_cartesia_tts() {
    let entry = find("cartesia").expect("cartesia catalogue entry");
    let mut cfg = Config::default();

    apply_primary_provider(&mut cfg, entry);
    assert_eq!(cfg.stt.backend, SttBackend::Cartesia);
    assert_eq!(cfg.tts.backend, TtsBackend::Cartesia);
    let before_cloud = cfg.tts.cloud.clone().expect("cartesia tts.cloud set");
    let before_voice = cfg.tts.voice.clone();

    enable_local_assistant_with_voice(&mut cfg);

    assert!(cfg.assistant.enabled);
    assert_eq!(cfg.assistant.backend, LlmBackend::Local);
    assert_eq!(cfg.tts.backend, TtsBackend::Cartesia);
    assert_eq!(cfg.tts.cloud.as_ref(), Some(&before_cloud));
    assert_eq!(cfg.tts.voice, before_voice);
}

/// 8. Local-only setup still gets local assistant audio when no earlier TTS
///    backend exists.
#[test]
fn local_assistant_fills_local_tts_when_none_selected() {
    let mut cfg = Config::default();

    enable_local_assistant_with_voice(&mut cfg);

    assert!(cfg.assistant.enabled);
    assert_eq!(cfg.assistant.backend, LlmBackend::Local);
    assert_eq!(cfg.tts.backend, TtsBackend::Local);
    assert!(cfg.tts.cloud.is_none());
    assert!(cfg.tts.voice.is_empty());
}

/// D2 — Customize-flow regression guard. A config carrying
/// `[stt].backend = "groq"`, `[polish].backend = "anthropic"`, and
/// `[tts].backend = "wyoming"` must survive (de)serialisation and
/// the catalogue helpers without anything flipping the TTS backend
/// to OpenAI/Groq/whatever. `wizard.rs` has a seed round-trip test
/// already; this is the broader Customize-mix
/// version.
#[test]
fn customize_groq_stt_anthropic_llm_wyoming_tts_round_trip() {
    let mut cfg = Config::default();
    cfg.stt.backend = SttBackend::Groq;
    cfg.polish.backend = LlmBackend::Anthropic;
    cfg.polish.enabled = true;
    cfg.tts.backend = TtsBackend::Wyoming;
    cfg.tts.wyoming =
        Some(TtsWyoming { uri: "tcp://piper.lan:10200".into(), ..TtsWyoming::default() });

    // TOML round-trip: serialise → parse → compare. Catches any
    // accidental `#[serde(skip)]` on the new TTS variants.
    let toml = toml::to_string(&cfg).expect("serialise customise mix");
    let parsed: Config = toml::from_str(&toml).expect("parse back");
    assert_eq!(parsed.stt.backend, SttBackend::Groq);
    assert_eq!(parsed.polish.backend, LlmBackend::Anthropic);
    assert_eq!(parsed.tts.backend, TtsBackend::Wyoming);
    assert_eq!(parsed.tts.wyoming.as_ref().map(|w| w.uri.as_str()), Some("tcp://piper.lan:10200"));
}

/// Every service in the free row runs dictation and cleanup in the cloud
/// from its one key, which is what "pick any, each one works fully" on
/// the welcome screen and the wizard's first question promises.
/// Connecting one later never switches the opt-in assistant on.
#[test]
fn every_free_service_covers_dictation_and_cleanup() {
    use fono::wizard::connect_provider;
    let free = fono_core::onboarding::free_dictation_providers();
    assert!(!free.is_empty());
    for entry in free {
        let mut cfg = Config::default();
        apply_primary_provider(&mut cfg, entry);
        assert_ne!(cfg.stt.backend, SttBackend::Local, "{} should transcribe", entry.id);
        assert_eq!(cfg.stt.cloud.as_ref().map(|c| c.api_key_ref.as_str()), Some(entry.key_env));
        assert!(cfg.polish.enabled);
        assert_ne!(cfg.polish.backend, LlmBackend::Local, "{} should clean up", entry.id);

        let mut later = Config::default();
        let assistant_before = later.assistant.enabled;
        connect_provider(&mut later, entry);
        assert_eq!(later.assistant.enabled, assistant_before, "{}", entry.id);
        assert_eq!(later.stt.backend, cfg.stt.backend);
    }
}
