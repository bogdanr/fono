// SPDX-License-Identifier: GPL-3.0-only
//! Networked voice-discovery probe.
//!
//! The only fallible/networked step of autodiscovery. Given a catalogue
//! [`VoiceDiscovery`] descriptor and an API key, it `GET`s the provider's
//! voice list (reusing the shared [`build_auth_get`] auth helper so the wire
//! shape matches key validation), then hands the JSON to the pure
//! [`map_discovered`] transform in `fono-core`. Returns a [`Palette`] or an
//! error — callers (the `fono voices discover` command) treat an error as
//! "leave the existing palette in place", so a failed probe never breaks
//! anything.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use fono_core::provider_catalog::{build_auth_get, VoiceDiscovery};
use fono_core::voice_catalog::VoiceInfo;
use fono_core::voice_discovery::{map_discovered, MAX_DISCOVERED_VOICES};
use fono_core::voice_palette::Palette;

/// Default discovery timeout for the explicit `fono voices discover` command
/// and the daemon-start background refresh.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Probe `descriptor.list_url` with `api_key` and return a bounded,
/// gender-balanced [`Palette`] (capped at [`MAX_DISCOVERED_VOICES`]).
///
/// Uses [`DEFAULT_DISCOVERY_TIMEOUT`]; callers that need a tighter bound (e.g.
/// the lazy `fono voices list` refresh) use [`discover_palette_capped`].
///
/// # Errors
/// Network failure, non-2xx status, unparseable JSON, or an empty mapped
/// result all yield an error; the caller keeps the previously active palette.
pub async fn discover_palette(descriptor: &VoiceDiscovery, api_key: &str) -> Result<Palette> {
    discover_palette_capped(descriptor, api_key, MAX_DISCOVERED_VOICES, DEFAULT_DISCOVERY_TIMEOUT)
        .await
}

/// As [`discover_palette`] but with an explicit cap and request timeout
/// (exposed for tests and the bounded lazy refresh).
///
/// # Errors
/// See [`discover_palette`].
pub async fn discover_palette_capped(
    descriptor: &VoiceDiscovery,
    api_key: &str,
    max: usize,
    timeout: Duration,
) -> Result<Palette> {
    let (url, headers) =
        build_auth_get(descriptor.list_url, descriptor.auth, api_key, descriptor.extra_headers);
    let client = reqwest::Client::new();
    let mut req = client.get(&url).timeout(timeout);
    for (h, v) in &headers {
        req = req.header(h, v);
    }
    let resp = req.send().await.with_context(|| format!("GET {url} for voice discovery"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_else(|_| "<unreadable body>".to_string());
        return Err(anyhow!("voice discovery returned {status}: {}", truncate(&body, 300)));
    }
    let body: serde_json::Value = resp.json().await.context("parse voice-list JSON")?;
    let palette = map_discovered(&body, descriptor, max);
    if palette.is_empty() {
        return Err(anyhow!("provider returned no usable voices for discovery"));
    }
    Ok(palette)
}

/// Timeout for one voice-list request of [`fetch_voice_catalog`].
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Most Cartesia pages to read: 100 voices each. Cartesia listed 1,000
/// voices on 2026-12-16.
const CARTESIA_MAX_PAGES: usize = 15;
/// Most languages to list Fish Audio voices for: one request each.
const FISH_MAX_LANGUAGES: usize = 6;

/// Fetch every voice `backend` lists for the account behind `api_key`.
/// Only the backends [`fono_core::voice_catalog::is_fetchable`] names have
/// a list to fetch.
///
/// Fish Audio's library is too large to fetch whole, so for it
/// `languages` (the user's, as codes such as `ro` or `en-GB`) picks what
/// to list: the account's own voices, then per language the voices Fish
/// licensed, designed or cloned professionally. That leaves out the
/// community uploads, many of which imitate real people.
///
/// # Errors
/// An unknown backend, a network failure, a non-2xx status, unparseable
/// JSON, or an empty list. The caller keeps the list it already has.
pub async fn fetch_voice_catalog(
    backend: &str,
    api_key: &str,
    languages: &[String],
) -> Result<Vec<VoiceInfo>> {
    use fono_core::voice_catalog as vc;
    let client = reqwest::Client::builder().timeout(CATALOG_REQUEST_TIMEOUT).build()?;
    let get = |url: String, headers: Vec<(&'static str, String)>| {
        let client = client.clone();
        async move {
            let mut req = client.get(&url);
            for (h, v) in headers {
                req = req.header(h, v);
            }
            let resp = req.send().await.with_context(|| format!("GET {url}"))?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(anyhow!("voice list returned {status}: {}", truncate(&body, 300)));
            }
            resp.json::<serde_json::Value>().await.context("parse voice-list JSON")
        }
    };
    let voices = match backend {
        "elevenlabs" => {
            let url = "https://api.elevenlabs.io/v1/voices".to_string();
            vc::parse_elevenlabs(&get(url, vec![("xi-api-key", api_key.to_string())]).await?)
        }
        "deepgram" => {
            let url = "https://api.deepgram.com/v1/models".to_string();
            let auth = vec![("Authorization", format!("Token {api_key}"))];
            vc::parse_deepgram_models(&get(url, auth).await?)
        }
        "cartesia" => {
            let mut all = Vec::new();
            let mut after: Option<String> = None;
            for _ in 0..CARTESIA_MAX_PAGES {
                let cursor = after.map(|id| format!("&starting_after={id}")).unwrap_or_default();
                let url = format!("https://api.cartesia.ai/voices?limit=100{cursor}");
                let headers = vec![
                    ("X-Api-Key", api_key.to_string()),
                    ("Cartesia-Version", "2026-08-14".to_string()),
                ];
                let (page, next) = vc::parse_cartesia_page(&get(url, headers).await?);
                all.extend(page);
                after = next;
                if after.is_none() {
                    break;
                }
            }
            all
        }
        "fish" => {
            let auth = || vec![("Authorization", format!("Bearer {api_key}"))];
            let base = "https://api.fish.audio/model?page_size=100";
            let mut all = vc::parse_fish_page(&get(format!("{base}&self=true"), auth()).await?);
            let mut langs: Vec<String> = Vec::new();
            for tag in languages.iter().map(String::as_str).chain(["en"]) {
                let bare = tag.trim().split(['-', '_']).next().unwrap_or("").to_lowercase();
                if !bare.is_empty() && !langs.contains(&bare) && langs.len() < FISH_MAX_LANGUAGES {
                    langs.push(bare);
                }
            }
            for lang in langs {
                let url = format!(
                    "{base}&language={lang}&source=licensed&source=voice_design&source=pvc"
                );
                for voice in vc::parse_fish_page(&get(url, auth()).await?) {
                    if !all.iter().any(|v| v.id == voice.id) {
                        all.push(voice);
                    }
                }
            }
            all
        }
        other => return Err(anyhow!("the {other} backend has no voice list to fetch")),
    };
    if voices.is_empty() {
        return Err(anyhow!("{backend} returned no voices"));
    }
    Ok(voices)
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
