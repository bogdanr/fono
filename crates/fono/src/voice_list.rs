// SPDX-License-Identifier: GPL-3.0-only
//! Keeps each cloud TTS backend's voice list fresh.
//!
//! [`fono_core::voice_catalog`] reads the list; this fetches it from the
//! provider when the cached copy is missing or old, and never fails: on
//! any problem the caller gets the list that was already there.

use std::path::Path;

use fono_core::config::Config;
use fono_core::voice_catalog::{is_fetchable, VoiceCatalog};
use fono_core::voice_discovery::{now_unix, DISCOVERY_MAX_AGE_SECS};
use fono_core::Secrets;

/// The API key to list `backend`'s voices with: the configured
/// `[tts.cloud].api_key_ref` when `backend` is the active one, else the
/// provider's usual key name.
fn list_key(cfg: &Config, secrets: &Secrets, backend: &str) -> Option<String> {
    let parsed = fono_core::providers::parse_tts_backend(backend)?;
    let configured = (parsed == cfg.tts.backend)
        .then(|| cfg.tts.cloud.as_ref().map(|c| c.api_key_ref.trim().to_string()))
        .flatten()
        .filter(|r| !r.is_empty());
    let key_ref =
        configured.unwrap_or_else(|| fono_core::providers::tts_key_env(&parsed).to_string());
    secrets.resolve(&key_ref)
}

/// The voices of `backend`, fetched from the provider first when the
/// cached list is missing or older than a day (`force` fetches regardless).
/// The second value says what happened, for callers that report it.
pub async fn voices(
    cfg: &Config,
    secrets: &Secrets,
    cache_dir: &Path,
    backend: &str,
    force: bool,
) -> (VoiceCatalog, Refresh) {
    let current = VoiceCatalog::load(Some(cache_dir), backend);
    if !is_fetchable(backend) {
        return (current, Refresh::BuiltIn);
    }
    if !force && !current.is_stale(now_unix(), DISCOVERY_MAX_AGE_SECS) {
        return (current, Refresh::Fresh);
    }
    let Some(key) = list_key(cfg, secrets, backend) else {
        return (current, Refresh::NoKey);
    };
    let languages = &cfg.general.languages;
    match fono_tts::discovery::fetch_voice_catalog(backend, &key, languages).await {
        Ok(voices) => {
            let fetched =
                VoiceCatalog { backend: backend.to_string(), fetched_at_unix: now_unix(), voices };
            if let Err(e) = fetched.save(cache_dir) {
                tracing::debug!("could not cache the {backend} voice list: {e}");
            }
            // Re-read so built-in voices the provider does not list are added.
            (VoiceCatalog::load(Some(cache_dir), backend), Refresh::Fetched)
        }
        Err(e) => (current, Refresh::Failed(format!("{e:#}"))),
    }
}

/// What [`voices`] did to produce its list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refresh {
    /// The backend's voice set is fixed and built in.
    BuiltIn,
    /// The cached list was recent enough.
    Fresh,
    /// The list was fetched from the provider just now.
    Fetched,
    /// No API key for the provider; the list is the built-in one or an
    /// old cached one.
    NoKey,
    /// The provider could not be reached; same fallback as `NoKey`.
    Failed(String),
}
