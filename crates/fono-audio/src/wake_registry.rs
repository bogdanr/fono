// SPDX-License-Identifier: GPL-3.0-only
//! Wake-word models: what is hosted, what is on disk, and the fetch.
//!
//! **The hosted models are not compiled in.** They are listed in the
//! `wake_models` section of the `fono-voice` mirror's `manifest.json`, which
//! the daemon reads at startup, retrying later only if that read failed
//! ([`manifest`]). Publishing a new model therefore needs no new Fono
//! build. Each entry is a SHA-256-pinned
//! `.ort` file under the release tag of the ONNX Runtime ABI it was converted
//! for (`ort-<version>`); it is fetched and verified through
//! [`fono_download::download`], reusing a cached copy whose hash matches.
//!
//! **What is compiled in** is only what the detector code itself depends on:
//! the two shared graphs every phrase rides on ([`MELSPEC`], [`EMBEDDING`]),
//! pinned by hash.
//!
//! **Local models** need nothing from the mirror: any `<id>.ort` placed in
//! the wake-word cache directory loads and is listed ([`catalog`]). A small
//! optional `<id>.json` beside it supplies a label, a starting threshold and
//! a license ([`Sidecar`]); Fono writes one for every model it downloads, so
//! a hosted model keeps its label and license while offline.
//!
//! **Why `.ort`:** the shipped binary links the *minimal* onnxruntime
//! (ADR 0032), which loads only `.ort` flatbuffer models. The classifier
//! basename is always `<id>.ort`, matching `fono::wake::try_load_onnx`.
//!
//! **Licensing:** the upstream openWakeWord phrases are CC-BY-NC-SA-4.0.
//! They are never bundled, and the user is notified when one is downloaded
//! ([`HostedWakeModel::license_notice`]); the notice informs, it does not gate.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// ONNX Runtime version the wake `.ort` assets are converted for. Must match
/// the linked runtime ABI (ADR 0032) — the same value the voice stack and
/// `scripts/fetch-onnxruntime.sh` pin. Selects the manifest section to read.
pub const ORT_VERSION: &str = "1.24.2";

/// Release tag the shared graphs live under on the mirror, named for the
/// ONNX Runtime ABI (ADR 0033).
pub const RELEASE_TAG: &str = "ort-1.24.2";

/// Default mirror base URL: the `fono-voice` repo's release-download root —
/// the **same** mirror the local voices use (ADR 0033). Override via the
/// `base_url` argument to [`fetch_model`] for forks, self-hosting, or a CDN.
pub const DEFAULT_BASE_URL: &str = "https://github.com/bogdanr/fono-voice/releases/download";

/// Where the mirror's asset index lives; its `wake_models` section is the
/// list of hosted wake models.
pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/bogdanr/fono-voice/main/manifest.json";

/// Phrase used when wake detection is needed but `[wakeword].phrases` is
/// empty — notably the auto-served Wyoming wake service.
///
/// **TEMPORARY.** The intended default is a clean-license `hey_fono`, which
/// is not published yet; until it is, this names the community `hey_jarvis`
/// conversion (**CC-BY-NC-SA-4.0, NonCommercial** — the user is notified when
/// it is downloaded). Flip it back to `"hey_fono"` once that model is hosted.
pub const DEFAULT_WAKE_MODEL: &str = "hey_jarvis";

/// Threshold a model starts from when nothing says otherwise.
pub const DEFAULT_THRESHOLD: f32 = 0.5;

/// One compiled-in downloadable file: its basename (on disk and on the
/// mirror), the release tag it lives under, and its pinned hash.
#[derive(Debug, Clone, Copy)]
pub struct WakeAsset {
    pub file: &'static str,
    pub release_tag: &'static str,
    /// Lowercase-hex SHA-256.
    pub sha256: &'static str,
}

/// Shared Apache-2.0 melspectrogram graph (`.ort` conversion of the
/// openWakeWord v0.5.1 `melspectrogram.onnx`). Reused by every classifier.
pub const MELSPEC: WakeAsset = WakeAsset {
    file: "melspectrogram.ort",
    release_tag: RELEASE_TAG,
    sha256: "80827b4a8f15c67b89c55114ad674bfcc5ab1e7a843330a2325bac274146e104",
};

/// Shared frozen Google `speech_embedding` backbone (Apache-2.0; `.ort`
/// conversion of the openWakeWord v0.5.1 `embedding_model.onnx`).
pub const EMBEDDING: WakeAsset = WakeAsset {
    file: "embedding.ort",
    release_tag: RELEASE_TAG,
    sha256: "4214565a4a21a20ac066cf91e97300fe567009a2ee973c27714b47dea8a95612",
};

/// Build the full download URL for an asset: `{base}/{release_tag}/{file}`.
/// Identical join to `fono_tts::voices::asset_url`.
#[must_use]
pub fn asset_url(base_url: &str, release_tag: &str, file: &str) -> String {
    format!("{}/{}/{}", base_url.trim_end_matches('/'), release_tag, file)
}

/// The cache directory wake-word assets live in, mirroring the
/// `models/<kind>` convention used by the STT and voice model dirs.
#[must_use]
pub fn wakeword_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("models").join("wakeword")
}

/// On-disk paths of a wake model: the shared graphs plus its classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWakeModel {
    pub melspec: PathBuf,
    pub embedding: PathBuf,
    pub classifier: PathBuf,
}

/// Where a model's files live on disk, for any id (hosted or local). The
/// classifier is `<id>.ort`, matching `fono::wake::try_load_onnx`.
#[must_use]
pub fn model_paths(id: &str, cache_dir: &Path) -> ResolvedWakeModel {
    let dir = wakeword_dir(cache_dir);
    ResolvedWakeModel {
        melspec: dir.join(MELSPEC.file),
        embedding: dir.join(EMBEDDING.file),
        classifier: dir.join(format!("{id}.ort")),
    }
}

/// A wake model hosted on the mirror, as listed in its manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct HostedWakeModel {
    pub id: String,
    pub label: String,
    /// License identifier as published (e.g. `CC-BY-NC-SA-4.0`).
    pub license: String,
    pub noncommercial: bool,
    /// Threshold to start from when the model is picked.
    pub threshold: f32,
    /// Classifier asset name on the mirror and in the cache (`<id>.ort`).
    pub file: String,
    pub release_tag: String,
    /// Lowercase-hex SHA-256; always a real pin.
    pub sha256: String,
}

impl HostedWakeModel {
    /// The text shown before a NonCommercial model is downloaded; `None` for
    /// a model without that restriction.
    #[must_use]
    pub fn license_notice(&self) -> Option<String> {
        self.noncommercial.then(|| {
            format!(
                "The \"{}\" wake model is licensed under {} (NonCommercial). It is NOT part of \
                 Fono and is NOT bundled. By downloading it you acknowledge that you may use it \
                 for non-commercial purposes only, must give attribution, and must share any \
                 adaptations under the same license.",
                self.label, self.license
            )
        })
    }
}

fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !s.starts_with('.')
}

/// Read the `wake_models` of this build's ONNX Runtime version out of the
/// mirror manifest. An entry is kept only if it is complete and safe to act
/// on: a plain id, a classifier named `<id>.ort`, marked hosted, and pinned
/// by a real SHA-256 — nothing from the network is ever fetched unpinned.
/// Malformed entries are skipped, not fatal.
pub fn parse_manifest(text: &str) -> Result<Vec<HostedWakeModel>> {
    let v: serde_json::Value = serde_json::from_str(text).context("manifest is not JSON")?;
    let abi = v
        .get("ort_abi_versions")
        .and_then(|a| a.get(ORT_VERSION))
        .with_context(|| format!("manifest has no entry for onnxruntime {ORT_VERSION}"))?;
    let release_tag = abi.get("release_tag").and_then(|t| t.as_str()).unwrap_or(RELEASE_TAG);
    if !safe_name(release_tag) {
        anyhow::bail!("manifest release tag is not a plain name");
    }
    let mut out: Vec<HostedWakeModel> = Vec::new();
    for m in abi.get("wake_models").and_then(|w| w.as_array()).into_iter().flatten() {
        let text_of = |k: &str| m.get(k).and_then(|x| x.as_str()).map(str::trim).unwrap_or("");
        let id = text_of("id");
        let file = m.get("file").and_then(|f| f.get("name")).and_then(|x| x.as_str()).unwrap_or("");
        let sha =
            m.get("file").and_then(|f| f.get("sha256")).and_then(|x| x.as_str()).unwrap_or("");
        let shared = file == MELSPEC.file || file == EMBEDDING.file;
        let pinned = sha.len() == 64
            && sha.chars().all(|c| c.is_ascii_hexdigit())
            && sha.chars().any(|c| c != '0');
        let ok = safe_name(id)
            && !id.contains('.')
            && file == format!("{id}.ort")
            && !shared
            && pinned
            && text_of("status") == "hosted"
            && matches!(text_of("engine"), "" | "openwakeword")
            && !out.iter().any(|o| o.id == id);
        if !ok {
            tracing::debug!(
                "manifest wake model {id:?} skipped (incomplete, unpinned or not hosted)"
            );
            continue;
        }
        let license = text_of("license");
        let threshold = m
            .get("threshold")
            .and_then(serde_json::Value::as_f64)
            .map(|t| t as f32)
            .filter(|t| (0.0..=1.0).contains(t))
            .unwrap_or(DEFAULT_THRESHOLD);
        out.push(HostedWakeModel {
            id: id.to_string(),
            label: Some(text_of("label"))
                .filter(|l| !l.is_empty())
                .map_or_else(|| label_from_id(id), String::from),
            noncommercial: m
                .get("noncommercial")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or_else(|| license.contains("-NC")),
            license: license.to_string(),
            threshold,
            file: file.to_string(),
            release_tag: release_tag.to_string(),
            sha256: sha.to_ascii_lowercase(),
        });
    }
    Ok(out)
}

/// The manifest's wake models, once a read has succeeded.
static MANIFEST: tokio::sync::OnceCell<Vec<HostedWakeModel>> = tokio::sync::OnceCell::const_new();

/// The hosted wake models. The daemon asks at startup; once a read succeeds,
/// every later call returns that answer without touching the network. A
/// failed read (offline, say) is not remembered: the next caller — opening
/// the wake-word settings, or a model download — tries once more, and until
/// one succeeds the list is empty (models already on disk keep working).
/// Concurrent callers share one read.
pub async fn manifest() -> &'static [HostedWakeModel] {
    let loaded = MANIFEST
        .get_or_try_init(|| async {
            let text = fono_download::fetch_text(
                MANIFEST_URL,
                4 * 1024 * 1024,
                std::time::Duration::from_secs(6),
            )
            .await?;
            let models = parse_manifest(&text)?;
            tracing::debug!("wake manifest: {} hosted model(s)", models.len());
            anyhow::Ok(models)
        })
        .await;
    match loaded {
        Ok(models) => models,
        Err(e) => {
            tracing::warn!("wake: could not read the hosted model list: {e:#}");
            &[]
        }
    }
}

/// The hosted wake models if a read has already succeeded; never waits.
#[must_use]
pub fn manifest_if_read() -> Option<&'static [HostedWakeModel]> {
    MANIFEST.get().map(Vec::as_slice)
}

/// One download at a time: the local listener and the Wyoming service may
/// both ask for the same files at startup.
static FETCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fetch and verify a hosted wake model by id: the shared graphs plus its
/// classifier, into the wake-word cache dir. Files already cached with the
/// right hash are reused (no download). Errors for an id the mirror's
/// manifest does not list.
///
/// `base_url` overrides [`DEFAULT_BASE_URL`]; pass `None` for the default.
pub async fn fetch_model(
    id: &str,
    cache_dir: &Path,
    base_url: Option<&str>,
) -> Result<ResolvedWakeModel> {
    let model = manifest()
        .await
        .iter()
        .find(|m| m.id == id)
        .with_context(|| format!("wake model '{id}' is not in the hosted model list"))?;
    fetch_hosted(model, cache_dir, base_url).await
}

async fn fetch_hosted(
    model: &HostedWakeModel,
    cache_dir: &Path,
    base_url: Option<&str>,
) -> Result<ResolvedWakeModel> {
    let _one_at_a_time = FETCH.lock().await;
    if let Some(notice) = model.license_notice() {
        tracing::warn!(model = model.id, "{notice}");
    }
    let base = base_url.unwrap_or(DEFAULT_BASE_URL);
    let dir = wakeword_dir(cache_dir);
    let melspec = fetch_file(MELSPEC.file, MELSPEC.release_tag, MELSPEC.sha256, base, &dir).await?;
    let embedding =
        fetch_file(EMBEDDING.file, EMBEDDING.release_tag, EMBEDDING.sha256, base, &dir).await?;
    let classifier = fetch_file(&model.file, &model.release_tag, &model.sha256, base, &dir).await?;
    // Remember what the mirror said about it, for the picker and `fono
    // doctor` when the manifest cannot be read.
    let sidecar = serde_json::json!({
        "label": model.label,
        "threshold": model.threshold,
        "license": model.license,
        "noncommercial": model.noncommercial,
    });
    if let Err(e) = std::fs::write(dir.join(format!("{}.json", model.id)), format!("{sidecar:#}\n"))
    {
        tracing::debug!("wake: could not write the sidecar for {}: {e}", model.id);
    }
    Ok(ResolvedWakeModel { melspec, embedding, classifier })
}

/// Fetch one file into `dir`, reusing a cached copy whose SHA-256 already
/// matches. Returns the path to the verified file.
async fn fetch_file(
    file: &str,
    release_tag: &str,
    sha256: &str,
    base_url: &str,
    dir: &Path,
) -> Result<PathBuf> {
    let dest = dir.join(file);
    if dest.is_file() {
        let actual = fono_download::sha256_file(&dest)
            .await
            .with_context(|| format!("hash cached {}", dest.display()))?;
        if actual.eq_ignore_ascii_case(sha256) {
            tracing::debug!("wake asset {file} present and verified (cache hit)");
            return Ok(dest);
        }
        tracing::warn!("cached {} failed checksum; re-downloading", dest.display());
    }
    let url = asset_url(base_url, release_tag, file);
    fono_download::download(&url, &dest, sha256)
        .await
        .with_context(|| format!("download wake asset {url}"))?;
    Ok(dest)
}

/// A label for a model known only by its file name: `hey_pulica` → "Hey Pulica".
#[must_use]
pub fn label_from_id(id: &str) -> String {
    id.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The optional `<id>.json` beside an `<id>.ort`. Every field is optional,
/// and a missing or unreadable file is not an error: the model still loads
/// and is listed, with a label made from its file name.
///
/// ```json
/// { "label": "Hey Pulică", "threshold": 0.5, "license": "private" }
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sidecar {
    pub label: Option<String>,
    pub threshold: Option<f32>,
    pub license: Option<String>,
    pub noncommercial: bool,
}

/// Read the sidecar of model `id`, if there is a usable one.
#[must_use]
pub fn sidecar(cache_dir: &Path, id: &str) -> Sidecar {
    let path = wakeword_dir(cache_dir).join(format!("{id}.json"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return Sidecar::default();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        tracing::debug!("wake sidecar {id}.json is not valid JSON; ignoring it");
        return Sidecar::default();
    };
    let text_of = |k: &str| {
        v.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).map(String::from)
    };
    let license = text_of("license");
    Sidecar {
        label: text_of("label"),
        threshold: v
            .get("threshold")
            .and_then(serde_json::Value::as_f64)
            .map(|t| t as f32)
            .filter(|t| (0.0..=1.0).contains(t)),
        noncommercial: v
            .get("noncommercial")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or_else(|| license.as_deref().is_some_and(|l| l.contains("-NC"))),
        license,
    }
}

/// Where a model in the picker comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeModelSource {
    /// Listed on the mirror; fetched (and hash-checked) on first use.
    Hosted,
    /// A classifier file in the wake-word cache directory that the mirror
    /// does not list (or lists with different bytes).
    Local,
}

/// One row of the wake-model picker.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeModelInfo {
    /// `[wakeword].phrases[].model` value; the file is `<id>.ort`.
    pub id: String,
    pub label: String,
    pub source: WakeModelSource,
    /// The classifier file is on disk and will be used as it is.
    pub installed: bool,
    pub license: Option<String>,
    pub noncommercial: bool,
    /// Threshold to start from when the model is picked.
    pub threshold: f32,
}

/// Every model the user can pick: `hosted` (the mirror's list, see
/// [`manifest`]) merged by id with the classifier files in the wake-word
/// cache directory.
///
/// - A hosted model whose cached file matches its SHA-256 is listed once, as
///   hosted and installed; one not on disk as hosted, not installed.
/// - Any other `<id>.ort` — including one that shares a hosted id but has
///   different bytes — is listed as local; that file is what loads.
///
/// Hosted models come first, in manifest order, then local ones by id.
pub async fn catalog(cache_dir: &Path, hosted: &[HostedWakeModel]) -> Vec<WakeModelInfo> {
    let dir = wakeword_dir(cache_dir);
    let mut local_ids: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(".ort")?;
            let shared = name == MELSPEC.file || name == EMBEDDING.file;
            (!shared && !id.is_empty() && e.path().is_file()).then(|| id.to_string())
        })
        .collect();
    local_ids.sort_unstable();

    let mut out = Vec::new();
    for entry in hosted {
        let on_disk = local_ids.contains(&entry.id);
        if on_disk {
            let same = fono_download::sha256_file(&dir.join(&entry.file))
                .await
                .is_ok_and(|h| h.eq_ignore_ascii_case(&entry.sha256));
            if !same {
                continue; // listed below as the local file it is
            }
            local_ids.retain(|id| *id != entry.id);
        }
        out.push(WakeModelInfo {
            id: entry.id.clone(),
            label: entry.label.clone(),
            source: WakeModelSource::Hosted,
            installed: on_disk,
            license: Some(entry.license.clone()),
            noncommercial: entry.noncommercial,
            threshold: entry.threshold,
        });
    }
    for id in local_ids {
        let side = sidecar(cache_dir, &id);
        out.push(WakeModelInfo {
            label: side.label.unwrap_or_else(|| label_from_id(&id)),
            source: WakeModelSource::Local,
            installed: true,
            license: side.license,
            noncommercial: side.noncommercial,
            threshold: side.threshold.unwrap_or(DEFAULT_THRESHOLD),
            id,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"{ "ort_abi_versions": { "1.24.2": { "release_tag": "ort-1.24.2",
      "wake_models": [
        { "id": "hey_nova", "label": "Hey Nova", "engine": "openwakeword", "license": "Apache-2.0",
          "noncommercial": false, "threshold": 0.45, "status": "hosted",
          "file": { "name": "hey_nova.ort", "size": 1, "sha256": "ab00000000000000000000000000000000000000000000000000000000000001" } },
        { "id": "hey_fono", "label": "Hey Fono", "license": "Apache-2.0", "status": "hosted",
          "file": { "name": "hey_fono.ort", "sha256": "cd00000000000000000000000000000000000000000000000000000000000002" } },
        { "id": "hey_jarvis", "label": "Tampered", "license": "MIT", "status": "hosted",
          "file": { "name": "hey_jarvis.ort", "sha256": "ef00000000000000000000000000000000000000000000000000000000000003" } },
        { "id": "unpinned", "status": "hosted",
          "file": { "name": "unpinned.ort", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" } },
        { "id": "planned", "status": "planned",
          "file": { "name": "planned.ort", "sha256": "ab00000000000000000000000000000000000000000000000000000000000004" } },
        { "id": "../evil", "status": "hosted",
          "file": { "name": "../evil.ort", "sha256": "ab00000000000000000000000000000000000000000000000000000000000005" } },
        { "id": "mismatch", "status": "hosted",
          "file": { "name": "embedding.ort", "sha256": "ab00000000000000000000000000000000000000000000000000000000000006" } }
      ] } } }"#;

    #[test]
    fn manifest_keeps_only_complete_pinned_hosted_models() {
        let parsed = parse_manifest(SAMPLE_MANIFEST).unwrap();
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["hey_nova", "hey_fono", "hey_jarvis"]);
        assert_eq!(parsed[0].label, "Hey Nova");
        assert!((parsed[0].threshold - 0.45).abs() < 1e-6);
        assert_eq!(parsed[0].release_tag, "ort-1.24.2");
        assert!(parsed[0].license_notice().is_none());
        // No `noncommercial` field: read off the license id.
        assert!(!parsed[1].noncommercial);
    }

    #[test]
    fn manifest_for_another_runtime_version_is_an_error_not_a_panic() {
        assert!(parse_manifest(r#"{ "ort_abi_versions": { "9.9.9": {} } }"#).is_err());
        assert!(parse_manifest("not json").is_err());
        assert!(parse_manifest(r#"{ "ort_abi_versions": { "1.24.2": {} } }"#).unwrap().is_empty());
    }

    #[test]
    fn noncommercial_models_carry_a_notice() {
        let m = HostedWakeModel {
            id: "hey_jarvis".into(),
            label: "Hey Jarvis (community)".into(),
            license: "CC-BY-NC-SA-4.0".into(),
            noncommercial: true,
            threshold: 0.5,
            file: "hey_jarvis.ort".into(),
            release_tag: RELEASE_TAG.into(),
            sha256: "ab".repeat(32),
        };
        let notice = m.license_notice().unwrap();
        assert!(notice.contains("CC-BY-NC-SA-4.0") && notice.contains("NonCommercial"));
    }

    #[tokio::test]
    async fn catalog_merges_hosted_and_local_and_sidecar_is_optional() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = wakeword_dir(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["melspectrogram.ort", "embedding.ort", "hey_pulica.ort", "my-word.ort"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        // Hosted and on disk with the hosted bytes: installed.
        std::fs::write(dir.join("hey_nova.ort"), b"nova").unwrap();
        // Same id as a hosted model, different bytes: it is a local file.
        std::fs::write(dir.join("hey_jarvis.ort"), b"not the hosted bytes").unwrap();
        std::fs::write(
            dir.join("hey_pulica.json"),
            r#"{ "label": "Hey Pulică", "threshold": 0.45, "license": "private" }"#,
        )
        .unwrap();
        std::fs::write(dir.join("my-word.json"), "{ not json").unwrap();

        let mut hosted = parse_manifest(SAMPLE_MANIFEST).unwrap();
        hosted[0].sha256 = fono_download::sha256_file(&dir.join("hey_nova.ort")).await.unwrap();

        let list = catalog(tmp.path(), &hosted).await;
        let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["hey_nova", "hey_fono", "hey_jarvis", "hey_pulica", "my-word"]);
        let by = |id: &str| list.iter().find(|m| m.id == id).unwrap();
        assert!(by("hey_nova").installed && by("hey_nova").source == WakeModelSource::Hosted);
        assert!(!by("hey_fono").installed && by("hey_fono").source == WakeModelSource::Hosted);
        assert_eq!(by("hey_jarvis").source, WakeModelSource::Local);
        assert_eq!(by("hey_pulica").label, "Hey Pulică");
        assert!((by("hey_pulica").threshold - 0.45).abs() < 1e-6);
        assert_eq!(by("hey_pulica").license.as_deref(), Some("private"));
        // No usable sidecar: still listed, labelled from the file name.
        assert_eq!(by("my-word").label, "My Word");
        assert!(by("my-word").installed);
        assert!((by("my-word").threshold - DEFAULT_THRESHOLD).abs() < 1e-6);
    }

    #[tokio::test]
    async fn without_a_manifest_the_files_on_disk_are_still_listed() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(catalog(tmp.path(), &[]).await.is_empty());
        let dir = wakeword_dir(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hey_jarvis.ort"), b"x").unwrap();
        std::fs::write(
            dir.join("hey_jarvis.json"),
            r#"{ "label": "Hey Jarvis (community)", "license": "CC-BY-NC-SA-4.0" }"#,
        )
        .unwrap();
        let list = catalog(tmp.path(), &[]).await;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].label, "Hey Jarvis (community)");
        assert!(list[0].noncommercial && list[0].installed);
    }

    #[test]
    fn shared_graphs_are_pinned_ort_files_on_the_abi_tag() {
        for a in [&MELSPEC, &EMBEDDING] {
            assert_eq!(Path::new(a.file).extension().and_then(|e| e.to_str()), Some("ort"));
            assert_eq!(a.release_tag, format!("ort-{ORT_VERSION}"));
            assert!(a.sha256.len() == 64 && a.sha256.chars().any(|c| c != '0'));
        }
    }

    #[test]
    fn model_paths_land_under_the_wakeword_cache_dir() {
        let r = model_paths("hey_jarvis", Path::new("/cache"));
        let dir = wakeword_dir(Path::new("/cache"));
        assert_eq!(r.melspec, dir.join("melspectrogram.ort"));
        assert_eq!(r.embedding, dir.join("embedding.ort"));
        assert_eq!(r.classifier, dir.join("hey_jarvis.ort"));
    }

    #[test]
    fn asset_url_joins_without_double_slashes() {
        assert_eq!(
            asset_url("https://example.com/dl/", "ort-1.24.2", "a.ort"),
            "https://example.com/dl/ort-1.24.2/a.ort"
        );
    }
}
