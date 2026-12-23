// SPDX-License-Identifier: GPL-3.0-only
//! Daemon event loop: startup banner, global-hotkey listener, tray icon,
//! IPC server, FSM dispatcher, and the [`crate::session::SessionOrchestrator`]
//! that drives audio → STT → LLM → inject end to end.

use anyhow::{Context, Result};
use fono_core::{Config, Paths, Secrets};
use fono_hotkey::{
    HotkeyAction, HotkeyBindings, HotkeyControl, HotkeyControlSender, HotkeyEvent, RecordingFsm,
    State as FsmState,
};
use fono_ipc::{read_frame, write_frame, McpPhase, Request, Response};
use fono_tray::{Tray, TrayAction, TrayState};
#[cfg(feature = "interactive")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, info, warn};

use crate::cli::Verbosity;
use crate::session::SessionOrchestrator;

/// Translate the standard `Hold*` / `Toggle*` actions to their `Live*`
/// counterparts when `Config::live_preview()` is true (currently:
/// `[overlay].style == "transcript"`), the binary was built with
/// `--features interactive`, and an orchestrator is available to
/// drive the live state. Off otherwise — the action is passed
/// through unchanged.
///
/// `CancelPressed`, `ProcessingDone`, and `ProcessingStarted` are
/// always passed through; the FSM already routes Cancel from any
/// state to Idle.
fn translate_for_live_preview(action: HotkeyAction, live_preview_enabled: bool) -> HotkeyAction {
    #[cfg(feature = "interactive")]
    {
        if live_preview_enabled {
            return match action {
                HotkeyAction::HoldPressed => HotkeyAction::LiveHoldPressed,
                HotkeyAction::HoldReleased => HotkeyAction::LiveHoldReleased,
                HotkeyAction::TogglePressed => HotkeyAction::LiveTogglePressed,
                other => other,
            };
        }
    }
    #[cfg(not(feature = "interactive"))]
    {
        let _ = live_preview_enabled;
    }
    action
}

/// One-shot guard so the "Live dictation active" desktop notification
/// fires only on the first successful `StartLiveDictation` per daemon
/// run. Helps users discover the overlay without nagging on every
/// hotkey press.
#[cfg(feature = "interactive")]
static LIVE_FIRST_RUN_NOTIFIED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "interactive")]
fn notify_live_first_run() {
    // Mark first-run for any future use; the toast was removed because
    // the on-screen overlay is the user-visible indicator.
    let _ =
        LIVE_FIRST_RUN_NOTIFIED.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst);
}

#[allow(clippy::too_many_lines, clippy::cognitive_complexity, clippy::if_not_else)]
pub async fn run(paths: &Paths, verbosity: Verbosity) -> Result<()> {
    let config_path = paths.config_file();
    let first_run = !config_path.exists();
    let mut config = Config::load(&config_path).context("load config")?;
    let mut config_dirty = false;
    if first_run {
        // No config on disk: pick a hardware-appropriate whisper model
        // so the daemon comes up working even when the user skipped the
        // wizard.
        let mut snap = fono_core::hwcheck::probe(&paths.cache_dir);
        // Upgrade `host_gpu` from the Vulkan probe before classifying;
        // see ADR 0028. Daemon shares the cached probe with the wizard.
        if snap.host_gpu == fono_core::hwcheck::HostGpu::None {
            snap.host_gpu = fono_core::vulkan_probe::probe().host_gpu_class();
        }
        // The CPU release variant cannot route inference to the host's
        // Vulkan GPU even when one is present; collapse host_gpu before
        // affordability scoring so we don't pre-pick a model that
        // relies on a GPU speedup we can't deliver.
        let inference_snap =
            snap.for_inference(matches!(crate::variant::VARIANT, crate::variant::Variant::Gpu));
        let picked = fono_stt::registry::ModelRegistry::pick_default_local(&inference_snap);
        if picked != config.stt.local.model {
            info!(
                "first run: defaulting whisper model to {:?} (was {:?})",
                picked, config.stt.local.model
            );
            config.stt.local.model = picked.into();
            config_dirty = true;
        }
    }
    if config.general.languages.is_empty() {
        // Whenever the allow-list is empty (fresh config, or pre-existing
        // config from a build that didn't populate it), seed from OS
        // locale signals. The wizard fills this explicitly when run, so
        // the only path here is "user skipped the wizard".
        let detected: Vec<String> =
            fono_core::locale::detect_user_languages_ranked().into_iter().map(|d| d.code).collect();
        if !detected.is_empty() {
            info!("auto-populating languages from OS locale: {detected:?}");
            config.general.languages = detected;
            config_dirty = true;
        }
    }
    // Resolve "on, but nowhere chosen yet" for the two language-model
    // roles. `none` on an *enabled* role is not a choice — it is the
    // absence of one, and it used to leave the role silently dead. Pick
    // the best thing actually available (a configured server, then a
    // saved cloud key, then the on-device model) and write it down, so
    // what the user sees in the tray and in `config.toml` is what is
    // really running. A role that is switched **off** is left alone.
    let secrets = Secrets::load(&paths.secrets_file()).context("load secrets")?;
    for (role, enabled, backend, url) in [
        ("cleanup", config.polish.enabled, &mut config.polish.backend, &config.polish.network.url),
        (
            "assistant",
            config.assistant.enabled,
            &mut config.assistant.backend,
            &config.assistant.network.url,
        ),
    ] {
        let resolved = fono_core::providers::resolve_llm_backend(
            *backend,
            enabled,
            &secrets,
            !url.trim().is_empty(),
        );
        if resolved != *backend {
            info!(
                "{role} is enabled with no backend chosen: defaulting to {}",
                fono_core::providers::llm_backend_str(&resolved)
            );
            *backend = resolved;
            config_dirty = true;
        }
    }
    if config_dirty {
        if let Err(e) = config.save(&config_path) {
            warn!("could not persist auto-populated config: {e:#}");
        }
    }

    // Propagate `[inject].backend` to fono-inject via env so every
    // call site (daemon, CLI subcommands, doctor) sees the same
    // effective backend without each one having to thread the config
    // through `Injector::detect()`. Leave the env untouched on the
    // `"auto"` default so debug overrides via the shell still win.
    apply_inject_backend_env(&config.inject);
    let config = Arc::new(config);
    print_banner(paths, &config, verbosity);

    // Best-effort, non-blocking voice-discovery refresh at daemon start.
    // Keeps the active cloud backend's voice palette fresh without delaying
    // startup; any failure (no key, network, provider error) is logged at
    // debug and leaves the existing cache untouched. The lazy `fono voices
    // list` refresh (>24h) complements this for long-lived daemons.
    if config.tts.voice_discovery {
        let backend = fono_core::providers::tts_backend_str(&config.tts.backend).to_string();
        // The full voice list (names, languages), refreshed when over a day old.
        if fono_core::voice_catalog::is_fetchable(&backend) {
            let (paths_bg, cfg_bg, backend) = (paths.clone(), Arc::clone(&config), backend.clone());
            tokio::spawn(async move {
                let secrets = Secrets::load(&paths_bg.secrets_file()).unwrap_or_default();
                let (list, refresh) = crate::voice_list::voices(
                    &cfg_bg,
                    &secrets,
                    &paths_bg.cache_dir,
                    &backend,
                    false,
                )
                .await;
                debug!("voice list for {backend}: {} voices ({refresh:?})", list.voices.len());
            });
        }
        if fono_core::provider_catalog::tts_discovery(&backend).is_some() {
            let paths_bg = paths.clone();
            let cfg_bg = Arc::clone(&config);
            tokio::spawn(async move {
                match crate::cli::refresh_discovered_palette(
                    &paths_bg,
                    &cfg_bg,
                    &backend,
                    fono_tts::discovery::DEFAULT_DISCOVERY_TIMEOUT,
                )
                .await
                {
                    Ok(crate::cli::RefreshOutcome::Refreshed(r)) => {
                        info!(
                            "voice discovery: refreshed {} voice(s) for {backend}",
                            r.voices.len()
                        );
                    }
                    Ok(_) => debug!("voice discovery: nothing to refresh for {backend}"),
                    Err(e) => debug!("voice discovery refresh failed for {backend}: {e:#}"),
                }
            });
        }
    }

    // Single-instance guard: probe the IPC socket. If a previous
    // daemon is alive it answers `connect()`; bail before we
    // duplicate it. Stale sockets (ConnectionRefused / ENOENT) and
    // the bind below replaces them cleanly.
    let socket_path = paths.ipc_socket();
    if socket_path.exists() {
        match fono_ipc::connect(&socket_path).await {
            Ok(_) => anyhow::bail!(
                "another fono daemon is already running (IPC socket {} is live). \
                 Stop it before starting a new instance (e.g. `pkill fono`).",
                socket_path.display()
            ),
            Err(_) => {
                tracing::debug!(
                    "stale IPC socket at {} — cleaning up and continuing",
                    socket_path.display()
                );
            }
        }
    }

    // Missing models download in the background, so a first start answers
    // right away instead of after a few hundred MB. The orchestrator reloads
    // once they land.
    let downloading = crate::models::downloads_pending(paths, &config);
    if !downloading {
        if let Err(e) = crate::models::ensure_models(paths, &config).await {
            warn!("model preflight failed: {e:#}");
        }
    }

    // ---------------------------------------------------------------
    // FSM + channels
    // ---------------------------------------------------------------
    let (fsm, mut fsm_events) = RecordingFsm::new();
    let fsm = Arc::new(Mutex::new(fsm));
    let (action_tx, mut action_rx) = mpsc::unbounded_channel::<HotkeyAction>();

    // Shared "is the key physically held down?" flags. Constructed
    // here so the same `Arc<AtomicBool>`s are seen by both the
    // hotkey listener (writer) and the orchestrator's silence-watch
    // task (reader). See `fono_hotkey::KeyHeldFlags` for the
    // motivation.
    let held_flags = fono_hotkey::KeyHeldFlags::new();

    // ---------------------------------------------------------------
    // Build the orchestrator. STT failure → degraded mode (hotkeys
    // still register but recording emits a warning instead of audio).
    // ---------------------------------------------------------------
    let orchestrator: Option<Arc<SessionOrchestrator>> = match SessionOrchestrator::new(
        Arc::clone(&config),
        &secrets,
        paths,
        action_tx.clone(),
        held_flags.clone(),
    ) {
        Ok(o) => Some(Arc::new(o)),
        Err(e) => {
            warn!(
                "STT backend unavailable; daemon running in DEGRADED mode \
                 (hotkeys are live but recording will be skipped): {e:#}"
            );
            None
        }
    };

    if downloading {
        spawn_model_downloads(paths, orchestrator.as_ref(), None);
    }

    // ---------------------------------------------------------------
    // Always-on wake-word listener (Phases D/E). Off unless
    // `[wakeword].enabled`. Owns a single capture stream that is held
    // only while the FSM is Idle and dropped during any active session
    // (suspend/resume below), and fires the configured `HotkeyAction`
    // into the same `action_tx` as the physical hotkey on detection.
    // ---------------------------------------------------------------
    let wake = crate::wake::spawn(config.as_ref(), paths, action_tx.clone());

    // ---------------------------------------------------------------
    // Global hotkey listener
    //
    // Skipped entirely on headless hosts (no `DISPLAY`, no
    // `WAYLAND_DISPLAY`). The `global-hotkey` 0.6.4 crate spawns an X11
    // events_processor thread that calls `XOpenDisplay(NULL)` and then
    // dereferences the returned pointer via `XDefaultRootWindow` *without
    // checking for NULL* — when no X server is reachable the thread
    // segfaults, taking the whole daemon with it. The same `fono`
    // binary is used for headless inference servers (see `fono serve`),
    // so we runtime-gate exactly the way the tray already does
    // (see "Tray icon — runtime-gated" below).
    //
    // The daemon still serves IPC on the headless path, so
    // `fono toggle`, `fono record`, `fono transcribe`, etc. continue to
    // work; only the global hotkey grab is unavailable, which is
    // meaningless on a host with no kernel input focus anyway.
    // ---------------------------------------------------------------
    let bindings = HotkeyBindings {
        dictation: config.hotkeys.dictation.clone(),
        cancel: config.hotkeys.cancel.clone(),
        assistant: config.hotkeys.assistant.clone(),
    };
    let forced_backend = std::env::var("FONO_HOTKEY_BACKEND").ok().and_then(|v| {
        let parsed = fono_hotkey::HotkeyBackend::parse(&v);
        if parsed.is_none() && !v.trim().is_empty() {
            warn!("unknown FONO_HOTKEY_BACKEND={v:?}; falling back to auto-detection");
        }
        parsed
    });
    let cancel_ctrl: Option<HotkeyControlSender> = if crate::is_graphical_session() {
        match fono_hotkey::spawn_with_backend(
            forced_backend,
            bindings,
            action_tx.clone(),
            held_flags.clone(),
        ) {
            Ok(Some(handle)) => {
                debug!("global hotkeys registered");
                Some(handle.control)
            }
            Ok(None) => {
                debug!("hotkey listener disabled by backend choice");
                None
            }
            Err(e) => {
                warn!(
                    "global hotkeys unavailable: {e:#}\n  \
                 (the daemon will still accept `fono toggle` via IPC)"
                );
                None
            }
        }
    } else {
        debug!("hotkey listener skipped (headless: no graphical session)");
        None
    };

    // ---------------------------------------------------------------
    // mDNS discovery. Starts after the
    // global hotkey grab so LAN browsing cannot delay local desktop
    // readiness. The Wyoming advertiser is managed alongside the LAN
    // listener below so both can be toggled live from the tray.
    // ---------------------------------------------------------------
    let discovery = spawn_discovery_if_enabled().await;
    let discovery_registry: Option<fono_net::discovery::Registry> =
        discovery.as_ref().map(|d| d.registry.clone());
    if let Some(registry) = discovery_registry.clone() {
        tokio::spawn(fono_net::discovery::ssdp::watch(registry.clone()));
        tokio::spawn(follow_network_speaker(paths.clone(), orchestrator.clone(), registry));
    }

    // ---------------------------------------------------------------
    // LAN Wyoming server. Off by default;
    // reconciled after the hotkey grab so optional network serving does
    // not hold up local dictation readiness. Held for the daemon's
    // lifetime; dropped on exit, which closes the listener and fires
    // the mDNS goodbye.
    // ---------------------------------------------------------------
    let wyoming_ctl = WyomingControl {
        rt: Arc::new(tokio::sync::Mutex::new(WyomingRuntime::default())),
        mdns: discovery.as_ref().and_then(|d| d.daemon.clone()),
        registry: discovery_registry.clone(),
    };
    wyoming_ctl.reconcile(&config, paths, orchestrator.as_ref()).await;

    // ---------------------------------------------------------------
    // Local LLM inference server (OpenAI + Ollama HTTP API; ADR 0036).
    // Off by default; spawned after the hotkey grab so optional network
    // serving does not hold up local dictation readiness. Held for the
    // daemon's lifetime; dropping the handles closes the listener and
    // fires the mDNS goodbye. Backend swaps (`fono use assistant …`) are
    // tracked live via the per-request provider closure. Toggling
    // `[server.llm].enabled` hot-reloads the listener in place — from the
    // tray (`ToggleLlmServer`) or from a browser config save (the web
    // settings `put_config` hook reconciles this control) — no restart
    // required, mirroring Wyoming.
    // ---------------------------------------------------------------
    let llm_ctl = LlmControl {
        rt: Arc::new(tokio::sync::Mutex::new(LlmRuntime::default())),
        mdns: discovery.as_ref().and_then(|d| d.daemon.clone()),
        registry: discovery_registry.clone(),
        paths: paths.clone(),
    };
    llm_ctl.reconcile(&config, orchestrator.as_ref()).await;

    // ---------------------------------------------------------------
    // Web settings UI server.
    // Off by default; loopback-only unless `[server.web].bind` is
    // widened. Serves the embedded browser settings page + JSON API.
    // Config writes go through the same save → orchestrator reload →
    // wake reload path as `fono use …`. The handle lives in a shared
    // slot so the tray's "Settings…" entry can lazy-start the
    // listener on first click; disabling `[server.web].enabled`
    // afterwards needs a restart.
    // ---------------------------------------------------------------
    let web_settings: WebSettingsSlot = Arc::new(tokio::sync::Mutex::new(
        spawn_web_settings_if_enabled(
            &config,
            paths,
            &secrets,
            orchestrator.as_ref(),
            &wake,
            &llm_ctl,
            &wyoming_ctl,
        )
        .await,
    ));

    // First start from the app menu: there was no terminal for the setup
    // wizard, so open the welcome screen in the browser instead. Without a
    // display (a server, an SSH session) there is nobody to show it to, and
    // the default local setup stands.
    if (crate::welcome::take_welcome_request() || first_run) && crate::is_graphical_session() {
        info!("first run: opening the welcome screen");
        Box::pin(open_settings_web_via_tray(
            paths,
            &web_settings,
            orchestrator.as_ref(),
            &wake,
            &llm_ctl,
            &wyoming_ctl,
            "#/welcome",
        ))
        .await;
    }

    // ---------------------------------------------------------------
    // Refresh what the connected homes and services offer, once, at
    // startup. The catalogue is a cache on disk, and until now nothing
    // ever refreshed it outside the settings page — so renaming a lamp
    // or adding an area left fono confidently insisting the device did
    // not exist, indefinitely. Anything the user changed while fono was
    // not running is picked up here instead.
    //
    // Backgrounded after a short delay so it never delays the hotkey
    // being ready, and deliberately quiet: a home that is switched off
    // logs a warning and leaves the last known catalogue in place, which
    // is strictly better than an empty one. The prompt cache is only
    // rebuilt if the refresh actually found something different.
    // ---------------------------------------------------------------
    if config.assistant.tools.enabled && !config.assistant.tools.mcp.is_empty() {
        let db = paths.tool_catalog_db();
        let config_path = paths.config_file();
        let secrets_path = paths.secrets_file();
        let orch_for_refresh = orchestrator.clone();
        tokio::spawn(async move {
            // Let model loading and the tray settle first; the first
            // spoken command cannot arrive sooner than this anyway.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let secrets = Secrets::load(&secrets_path).unwrap_or_default();
            let orch = orch_for_refresh.as_ref();
            match refresh_all_servers(&db, &config_path, &secrets, orch).await {
                Ok(_) => info!("startup refresh: device and area lists are up to date"),
                Err(e) => warn!("startup refresh: {e}"),
            }
        });
    }

    // ---------------------------------------------------------------
    // Background update checker — hits GitHub releases once on startup
    // and surfaces the result through `update_status` so the tray menu
    // (and IPC consumers) can render an "Update to vX.Y.Z" entry.
    // Honours `[update].auto_check`, `FONO_NO_UPDATE_CHECK=1`, and the
    // configured channel. Disabled entirely on package-managed installs
    // to avoid fighting the distro. One-shot rather than periodic — fono
    // is started often enough that a recurring timer would just add log
    // noise without catching releases any sooner.
    // ---------------------------------------------------------------
    let update_status: Arc<RwLock<Option<fono_update::UpdateStatus>>> = Arc::new(RwLock::new(None));
    {
        let cache_path = paths.state_dir.join("update.json");
        let current_version = env!("CARGO_PKG_VERSION");
        if let Some(cached) = fono_update::load_cache(&cache_path) {
            // Reject a stale cache whose `current` field doesn't match
            // the running binary (typical case: user just upgraded
            // 0.5.0 → 0.6.0 and the old cache still claims 0.5.0,
            // which would surface a bogus "Update available" entry
            // until the 10-second background re-check overwrites it).
            if cached.status.current() == current_version {
                *update_status.write().expect("update_status lock") = Some(cached.status);
            } else {
                tracing::debug!(
                    "update cache: discarding entry for v{} (running v{})",
                    cached.status.current(),
                    current_version
                );
            }
        }
        let pkg_managed =
            std::env::current_exe().map(|p| fono_update::is_package_managed(&p)).unwrap_or(false);
        let auto_check = config.update.auto_check
            && !pkg_managed
            && std::env::var_os("FONO_NO_UPDATE_CHECK").is_none_or(|v| v != "1");
        if auto_check {
            let channel = fono_update::Channel::parse(&config.update.channel)
                .unwrap_or(fono_update::Channel::Stable);
            let status_for_task = Arc::clone(&update_status);
            let cache_path_task = cache_path;
            tokio::spawn(async move {
                // Brief delay so the check doesn't compete with daemon
                // startup work (audio init, model load, tray spawn).
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                let current = env!("CARGO_PKG_VERSION");
                let current_prefix = crate::variant::VARIANT.release_asset_prefix();
                let st = fono_update::check(current, current_prefix, channel).await;
                match &st {
                    fono_update::UpdateStatus::Available { info: rel, .. } => {
                        if rel.is_variant_switch_only(current) {
                            info!(
                                "update check: GPU build available for v{} ({} — same version, \
                                 different variant; click \"Update for GPU acceleration\" in the tray to switch)",
                                rel.version, rel.asset_name
                            );
                        } else {
                            info!(
                                "update check: new version available {current} -> {} ({})",
                                rel.version, rel.html_url
                            );
                            // Said once per start: the check runs only then.
                            fono_core::notify::send(
                                &format!("Fono {} is available", rel.version),
                                &format!(
                                    "You have {current}. Choose \"Update to {}\" in the \
                                     Fono tray menu, or run `fono update`.",
                                    rel.tag
                                ),
                                "software-update-available",
                                10_000,
                                fono_core::notify::Urgency::Normal,
                            );
                        }
                    }
                    fono_update::UpdateStatus::UpToDate { current: c } => {
                        info!("update check: running latest version v{c}; no update available");
                    }
                    fono_update::UpdateStatus::CheckFailed { error, .. } => {
                        info!("update check: failed ({error}); will retry on next start");
                    }
                }
                fono_update::save_cache(&cache_path_task, &st);
                if let Ok(mut guard) = status_for_task.write() {
                    *guard = Some(st);
                }
            });
        } else if pkg_managed {
            debug!("update checker disabled: binary is package-managed");
        } else {
            debug!("update checker disabled by config / env");
        }
    }

    // ---------------------------------------------------------------
    // Tray icon — runtime-gated.
    //
    // The single Fono binary serves both graphical desktops and headless
    // servers. The tray crate is always compiled in; we just refuse to
    // spawn it when the host is headless (no `DISPLAY` and no
    // `WAYLAND_DISPLAY` in the daemon's environment). On a headless host
    // attempting to bring up an SNI tray either fails noisily (no D-Bus
    // session bus) or blocks the libappindicator thread forever — neither
    // is acceptable for the `fono serve` use case. Graphical sessions
    // without an SNI host (sway-without-waybar, bare X11) are handled
    // inside `fono-tray` itself: the tray task logs one warning and
    // exits cleanly while dictation + overlay continue.
    // ---------------------------------------------------------------
    let graphical = crate::is_graphical_session();
    // Actions that arrive over IPC but belong to the tray's dispatcher
    // (`Request::OpenSettings`); served beside the tray's own.
    let (ipc_tray_tx, mut ipc_tray_rx) = mpsc::unbounded_channel::<TrayAction>();
    let (tray, mut tray_rx) = if !graphical {
        debug!("tray skipped (headless: no graphical session)");
        let (_tx, rx) = mpsc::unbounded_channel::<TrayAction>();
        (None, rx)
    } else {
        // Tray menu's "Recent transcriptions" submenu reads from the
        // history DB on a 2-second poll. Provide a closure that returns
        // the cleaned text (or raw if no polish) of the last 10 rows.
        let history_db_path = paths.history_db();
        let recent_provider: fono_tray::RecentProvider = Arc::new(move || {
            let Ok(db) = fono_core::history::HistoryDb::open(&history_db_path) else {
                return Vec::new();
            };
            db.recent(fono_tray::RECENT_SLOTS)
                .map(|rows| rows.into_iter().map(|r| r.cleaned.unwrap_or(r.raw)).collect())
                .unwrap_or_default()
        });

        // STT / LLM submenu labels — restricted to backends the user
        // has actually configured (Local, plus any cloud backend whose
        // API key is present in secrets.toml or the environment). The
        // active backend is always included even if its key is missing
        // so the tray reflects reality. Snapshot at startup; users who
        // add a new key via `fono keys add` need to restart the daemon
        // to see it appear in the menu (v0.1 trade-off).
        let stt_backends: Vec<_> =
            fono_core::providers::configured_stt_backends(&secrets, &config.stt.backend);
        // Cleanup / assistant / TTS submenus mirror the STT one. We show
        // every "configured" backend (key present in secrets, plus
        // None / Local / Wyoming which never need a key) and the
        // active one even if its key is missing — same convention as
        // STT. `network` only appears once the role actually has a
        // server address, since a row pointing nowhere is a dead end.
        // Snapshot at startup; users who add a key via `fono keys add`
        // need a daemon restart to see it appear.
        let polish_backends: Vec<_> = fono_core::providers::configured_llm_backends(
            &secrets,
            &config.polish.backend,
            !config.polish.network.url.trim().is_empty(),
        );
        let assistant_backends: Vec<_> = fono_core::providers::configured_llm_backends(
            &secrets,
            &config.assistant.backend,
            !config.assistant.network.url.trim().is_empty(),
        );
        let tts_backends: Vec<_> = fono_core::providers::configured_tts_backends(
            &secrets,
            &config.tts.backend,
            config.tts.wyoming.as_ref().is_some_and(|w| !w.uri.trim().is_empty()),
        );
        let stt_labels: Vec<String> = stt_backends
            .iter()
            .map(|b| fono_core::providers::stt_backend_str(b).to_string())
            .collect();
        let polish_labels: Vec<String> = polish_backends
            .iter()
            .map(|b| {
                llm_menu_label(*b, &config.polish.network, &config.polish.local.model, &secrets)
            })
            .collect();
        let assistant_labels: Vec<String> = assistant_backends
            .iter()
            .map(|b| {
                llm_menu_label(
                    *b,
                    &config.assistant.network,
                    &config.assistant.local.model,
                    &secrets,
                )
            })
            .collect();
        let tts_labels: Vec<String> =
            tts_backends.iter().map(|b| tts_menu_label(b, &secrets)).collect();

        // Startup diagnostic for the "tray STT/LLM submenu sometimes
        // empty" intermittent — these labels are static after spawn,
        // so logging them once gives us a definitive answer about
        // whether the issue is data (empty here means empty menu) or
        // host rendering (non-empty here + empty menu means it's
        // KDE/GNOME mishandling LayoutUpdated). At debug to avoid
        // cluttering the default startup output.
        debug!("tray: configured STT backends ({}) = {:?}", stt_labels.len(), stt_labels);
        debug!("tray: configured polish backends ({}) = {:?}", polish_labels.len(), polish_labels);

        // Active-provider closure — tray polls this every ~2 s. Reads
        // the orchestrator's current backend pair (which already reflects
        // any `Reload`-driven hot-swap) and falls back to the on-disk
        // config string match when the orchestrator isn't available
        // (degraded mode).
        let orch_for_tray = orchestrator.clone();
        let config_path = paths.config_file();
        let active_provider: fono_tray::ActiveProvider = Arc::new(move || {
            let (stt_str, polish_str, assistant_str, tts_str) = orch_for_tray.as_ref().map_or_else(
                || {
                    fono_core::Config::load(&config_path)
                        .map(|c| {
                            (
                                fono_core::providers::stt_backend_str(&c.stt.backend).to_string(),
                                fono_core::providers::llm_backend_str(&c.polish.backend)
                                    .to_string(),
                                fono_core::providers::llm_backend_str(&c.assistant.backend)
                                    .to_string(),
                                fono_core::providers::tts_backend_str(&c.tts.backend).to_string(),
                            )
                        })
                        .unwrap_or_else(|_| {
                            ("local".into(), "none".into(), "none".into(), "none".into())
                        })
                },
                |o| o.active_backends_full(),
            );
            let stt_idx = stt_backends
                .iter()
                .position(|b| fono_core::providers::stt_backend_str(b) == stt_str)
                .and_then(|i| u8::try_from(i).ok())
                .unwrap_or(u8::MAX);
            let llm_idx = polish_backends
                .iter()
                .position(|b| fono_core::providers::llm_backend_str(b) == polish_str)
                .and_then(|i| u8::try_from(i).ok())
                .unwrap_or(u8::MAX);
            let assistant_idx = assistant_backends
                .iter()
                .position(|b| fono_core::providers::llm_backend_str(b) == assistant_str)
                .filter(|_| assistant_str != "none")
                .and_then(|i| u8::try_from(i).ok())
                .unwrap_or(u8::MAX);
            let tts_idx = tts_backends
                .iter()
                .position(|b| fono_core::providers::tts_backend_str(b) == tts_str)
                .and_then(|i| u8::try_from(i).ok())
                .unwrap_or(u8::MAX);
            fono_tray::ActiveBackends {
                stt: stt_idx,
                polish: llm_idx,
                assistant: assistant_idx,
                tts: tts_idx,
            }
        });

        let discovered_registry_for_tray = discovery_registry.clone();
        let local_wyoming_fullname_for_tray = local_wyoming_fullname(&config);
        let discovered_stt_provider: fono_tray::DiscoveredSttProvider = Arc::new(move || {
            discovered_wyoming_peers_for_tray(
                discovered_registry_for_tray.as_ref(),
                local_wyoming_fullname_for_tray.as_deref(),
            )
            .into_iter()
            .map(|p| p.tray_label())
            .collect()
        });

        // Preferences provider for the "Preferences" submenu — reads
        // the on-disk config every ~2 s so the tray reflects external
        // edits (`fono config edit`, `fono settings`) without a daemon
        // restart. Cheap: a single TOML parse, dropped after the
        // closure returns. We deliberately read disk rather than the
        // in-process Config Arc because tray-driven mutations write
        // to disk and reload the orchestrator — disk is the source of
        // truth that survives every code path.
        let config_path_for_prefs = paths.config_file();
        let config_path_for_autostart = config_path_for_prefs.clone();
        tokio::task::spawn_blocking(move || reconcile_login_autostart(&config_path_for_autostart));

        // Add Fono to coding agents installed since the last start, so
        // their next session has the voice tools with no setup step.
        let paths_for_agents = paths.clone();
        tokio::task::spawn_blocking(move || announce_new_agents(&paths_for_agents));
        let registry_for_prefs = discovery_registry.clone();
        let preferences_provider: fono_tray::PreferencesProvider = Arc::new(move || {
            preferences_snapshot_from_disk(&config_path_for_prefs, registry_for_prefs.as_ref())
        });

        let (t, rx) = fono_tray::spawn(
            "Fono — voice dictation",
            recent_provider,
            stt_labels,
            polish_labels,
            assistant_labels,
            tts_labels,
            active_provider,
            discovered_stt_provider,
            {
                // Render the "Update to vX.Y.Z" tray label whenever the
                // background checker has surfaced a newer release.
                // Returning `None` keeps the menu item on its default
                // "Check for updates…" copy, which still works as an
                // on-demand trigger when the user clicks it.
                let status = Arc::clone(&update_status);
                Arc::new(move || update_label(&status)) as fono_tray::UpdateProvider
            },
            {
                // Render the "Update for GPU acceleration" entry only on
                // a CPU-variant build with a usable Vulkan host. Probed
                // once at daemon startup and cached for the session —
                // hardware doesn't grow a GPU between ticks.
                let probe_is_usable =
                    matches!(crate::variant::VARIANT, crate::variant::Variant::Cpu,)
                        && fono_core::vulkan_probe::probe().is_usable();
                Arc::new(move || {
                    if probe_is_usable {
                        Some("Update for GPU acceleration".to_string())
                    } else {
                        None
                    }
                }) as fono_tray::GpuUpgradeProvider
            },
            {
                // Microphones provider for the "Microphone" submenu.
                // On Pulse/PipeWire hosts the audio server is the
                // authority on what's a microphone; on `Unknown` hosts
                // (macOS / Windows / pure-ALSA) the submenu is hidden
                // because the tray can't actually switch capture there.
                Arc::new(move || {
                    use fono_audio::devices::{list_input_devices, InputBackend};
                    let devices = list_input_devices();
                    // Hide the submenu on cpal-only hosts: leaving it
                    // populated would offer a switch we can't honour.
                    let pulse_only: Vec<_> = devices
                        .iter()
                        .filter(|d| matches!(d.backend, InputBackend::Pulse { .. }))
                        .collect();
                    if pulse_only.is_empty() {
                        return (Vec::new(), u8::MAX);
                    }
                    let names: Vec<String> =
                        pulse_only.iter().map(|d| d.display_name.clone()).collect();
                    let active_idx = pulse_only
                        .iter()
                        .position(|d| d.is_default)
                        .and_then(|i| u8::try_from(i).ok())
                        .unwrap_or(u8::MAX);
                    (names, active_idx)
                }) as fono_tray::MicrophonesProvider
            },
            preferences_provider,
            {
                // MCP provider: re-read the on-disk config on every ~2 s
                // tray tick, so the "MCP (local)" checkmark and the
                // "Coding agents" submenu follow external edits and the
                // tray-driven changes below without a daemon restart.
                let config_path_for_mcp = paths.config_file();
                let paths_for_mcp = paths.clone();
                Arc::new(move || {
                    let jobs = crate::agent_jobs::global()
                        .map(crate::agent_jobs::Jobs::running)
                        .unwrap_or_default();
                    let Ok(cfg) = fono_core::Config::load(&config_path_for_mcp) else {
                        return fono_tray::McpSnapshot {
                            enabled: true,
                            jobs,
                            ..fono_tray::McpSnapshot::default()
                        };
                    };
                    let agents =
                        tray_agent_rows(&cfg, &paths_for_mcp).into_iter().map(|(_, r)| r).collect();
                    fono_tray::McpSnapshot { enabled: cfg.mcp.enabled, agents, jobs }
                }) as fono_tray::McpProvider
            },
            {
                // Wyoming-enabled provider: same shape as the MCP
                // provider but reads `[server.wyoming].enabled`.
                // Default to `false` on a read error since the LAN
                // listener is off by default — a missing config
                // shouldn't render a misleading checkmark.
                let config_path_for_wyoming = paths.config_file();
                Arc::new(move || {
                    fono_core::Config::load(&config_path_for_wyoming)
                        .map(|c| c.server.wyoming.enabled)
                        .unwrap_or(false)
                }) as fono_tray::WyomingEnabledProvider
            },
            {
                // LLM-enabled provider: same shape as the Wyoming
                // provider but reads `[server.llm].enabled`. Default to
                // `false` on a read error since the listener is off by
                // default — a missing config shouldn't render a
                // misleading checkmark.
                let config_path_for_llm = paths.config_file();
                Arc::new(move || {
                    fono_core::Config::load(&config_path_for_llm)
                        .map(|c| c.server.llm.enabled)
                        .unwrap_or(false)
                }) as fono_tray::LlmEnabledProvider
            },
        );
        (Some(t), rx)
    };
    let tray = Arc::new(tray);

    // ---------------------------------------------------------------
    // FSM event consumer — drives the orchestrator pipeline.
    // ---------------------------------------------------------------
    {
        let tray = Arc::clone(&tray);
        let action_tx_ev = action_tx.clone();
        let orch = orchestrator.clone();
        let cancel_ctrl_ev = cancel_ctrl.clone();
        let tray_actions_ev = ipc_tray_tx.clone();
        tokio::spawn(async move {
            let mut setup_opened: Option<std::time::Instant> = None;
            while let Some(e) = fsm_events.recv().await {
                debug!("fsm event: {e:?}");
                // Nothing can answer: say so before the question, not after.
                if matches!(e, HotkeyEvent::StartAssistant)
                    && orch.as_ref().is_some_and(|o| !o.assistant_ready())
                {
                    let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                    // Only a key press opens a browser. The wake word can be
                    // a television, with nobody at the screen.
                    if crate::wake::take_assistant_by_wake() {
                        crate::session::notify_assistant_not_ready();
                    } else if setup_opened.is_none_or(|t| t.elapsed() >= SETUP_REOPEN_AFTER) {
                        setup_opened = Some(std::time::Instant::now());
                        info!("assistant key pressed with no assistant set up; opening settings");
                        let _ = tray_actions_ev.send(TrayAction::OpenAssistantSettings);
                    }
                    continue;
                }
                if let Some(ctrl) = cancel_ctrl_ev.as_ref() {
                    match e {
                        HotkeyEvent::StartRecording(_)
                        | HotkeyEvent::StartLiveDictation(_)
                        | HotkeyEvent::StartAssistant
                        | HotkeyEvent::RestartAssistant
                        // Keep Escape grabbed for the lifetime of a live
                        // session so the user can exit it with Escape.
                        | HotkeyEvent::EnterAssistantLive => {
                            let _ = ctrl.send(HotkeyControl::EnableCancel);
                        }
                        HotkeyEvent::StopRecording
                        | HotkeyEvent::StopLiveDictation
                        | HotkeyEvent::Cancel
                        | HotkeyEvent::StopAssistantPlayback
                        | HotkeyEvent::ExitAssistantLive => {
                            let _ = ctrl.send(HotkeyControl::DisableCancel);
                        }
                        HotkeyEvent::StopAssistant => {
                            // Keep Escape grabbed while we're in
                            // Thinking / Speaking — the user might
                            // bail out of a long reply.
                        }
                        HotkeyEvent::McpToolStarted(_) => {
                            let _ = ctrl.send(HotkeyControl::EnableCancel);
                        }
                        HotkeyEvent::McpToolCancelled | HotkeyEvent::McpToolDone => {
                            let _ = ctrl.send(HotkeyControl::DisableCancel);
                        }
                    }
                }
                if let Some(t) = tray.as_ref().as_ref() {
                    match e {
                        HotkeyEvent::StartRecording(_) | HotkeyEvent::StartLiveDictation(_) => {
                            t.set_state(TrayState::Recording);
                        }
                        HotkeyEvent::StopRecording | HotkeyEvent::StopLiveDictation => {
                            t.set_state(TrayState::Processing);
                        }
                        HotkeyEvent::Cancel | HotkeyEvent::StopAssistantPlayback => {
                            t.set_state(TrayState::Idle);
                        }
                        // Assistant flow: green during the recording
                        // phase (mirrors the overlay's green
                        // accent), then amber on release through
                        // the post-release pump (thinking +
                        // speaking). The amber matches both the
                        // overlay's "THINKING" panel and the
                        // colour the user already associates with
                        // "the LLM is working".
                        HotkeyEvent::StartAssistant => t.set_state(TrayState::Assistant),
                        // Barge-in restart re-enters the recording phase
                        // → green, same as a fresh assistant press.
                        HotkeyEvent::RestartAssistant => t.set_state(TrayState::Assistant),
                        HotkeyEvent::StopAssistant => t.set_state(TrayState::Processing),
                        // Live conversation mode: amber while the
                        // session is open; back to idle on exit.
                        HotkeyEvent::EnterAssistantLive => t.set_state(TrayState::Assistant),
                        HotkeyEvent::ExitAssistantLive => t.set_state(TrayState::Idle),
                        HotkeyEvent::McpToolStarted(_) => t.set_state(TrayState::Assistant),
                        HotkeyEvent::McpToolCancelled | HotkeyEvent::McpToolDone => {
                            t.set_state(TrayState::Idle);
                        }
                    }
                }
                let Some(o) = orch.as_ref() else {
                    // Degraded mode: just emit ProcessingDone so the FSM
                    // returns to Idle without us hanging.
                    if matches!(
                        e,
                        HotkeyEvent::StopRecording
                            | HotkeyEvent::StopLiveDictation
                            | HotkeyEvent::Cancel
                            | HotkeyEvent::StopAssistant
                            | HotkeyEvent::StopAssistantPlayback
                            | HotkeyEvent::RestartAssistant
                            | HotkeyEvent::EnterAssistantLive
                            | HotkeyEvent::ExitAssistantLive
                    ) {
                        let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        if let Some(t) = tray.as_ref().as_ref() {
                            t.set_state(TrayState::Idle);
                        }
                    }
                    continue;
                };
                match e {
                    HotkeyEvent::StartRecording(mode) => {
                        if let Err(err) = o.on_start_recording(mode).await {
                            warn!("start_recording failed: {err:#}");
                            notify_recording_failure(&err);
                            if let Some(t) = tray.as_ref().as_ref() {
                                t.set_state(TrayState::Idle);
                            }
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    HotkeyEvent::StopRecording => {
                        let tray_for_done = Arc::clone(&tray);
                        let o = Arc::clone(o);
                        tokio::spawn(async move {
                            o.on_stop_recording().await;
                            let _ = tray_for_done;
                        });
                    }
                    HotkeyEvent::Cancel => {
                        let o = Arc::clone(o);
                        tokio::spawn(async move {
                            o.on_cancel().await;
                        });
                    }
                    // Plan R7.4: live-dictation start/stop. Wires the
                    // streaming pipeline through the orchestrator's
                    // dedicated `on_start_live_dictation` /
                    // `on_stop_live_dictation` methods when the
                    // `interactive` feature is compiled in. Slim
                    // builds keep the original batch-fallback path so
                    // a config with `[interactive].enabled = true`
                    // still produces working dictation when the
                    // feature was opted out at build time.
                    #[cfg(feature = "interactive")]
                    HotkeyEvent::StartLiveDictation(mode) => {
                        tracing::debug!("live: started ({mode:?})");
                        if let Err(err) = o.on_start_live_dictation(mode).await {
                            warn!(
                                "start_live_dictation failed: {err:#} — \
                                 falling back to batch path"
                            );
                            if let Err(err2) = o.on_start_recording(mode).await {
                                warn!("start_recording fallback also failed: {err2:#}");
                                notify_recording_failure(&err2);
                                if let Some(t) = tray.as_ref().as_ref() {
                                    t.set_state(TrayState::Idle);
                                }
                                let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                            }
                        } else {
                            notify_live_first_run();
                        }
                    }
                    #[cfg(feature = "interactive")]
                    HotkeyEvent::StopLiveDictation => {
                        tracing::info!("live: stopped");
                        let o = Arc::clone(o);
                        tokio::spawn(async move {
                            o.on_stop_live_dictation().await;
                        });
                    }
                    #[cfg(not(feature = "interactive"))]
                    HotkeyEvent::StartLiveDictation(mode) => {
                        tracing::info!(
                            "live-dictation start ({mode:?}) — falling back to batch path \
                             (binary built without `--features interactive`)"
                        );
                        if let Err(err) = o.on_start_recording(mode).await {
                            warn!("start_recording failed: {err:#}");
                            notify_recording_failure(&err);
                            if let Some(t) = tray.as_ref().as_ref() {
                                t.set_state(TrayState::Idle);
                            }
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    #[cfg(not(feature = "interactive"))]
                    HotkeyEvent::StopLiveDictation => {
                        let o = Arc::clone(o);
                        tokio::spawn(async move {
                            o.on_stop_recording().await;
                        });
                    }
                    HotkeyEvent::StartAssistant => {
                        if let Err(err) = o.on_assistant_hold_press().await {
                            warn!("assistant start failed: {err:#}");
                            notify_recording_failure(&err);
                            if let Some(t) = tray.as_ref().as_ref() {
                                t.set_state(TrayState::Idle);
                            }
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    HotkeyEvent::StopAssistant => {
                        let o = Arc::clone(o);
                        tokio::spawn(async move {
                            o.on_assistant_hold_release().await;
                        });
                    }
                    HotkeyEvent::StopAssistantPlayback => {
                        let o = Arc::clone(o);
                        let action_tx = action_tx_ev.clone();
                        tokio::spawn(async move {
                            o.on_assistant_stop().await;
                            // Cancellation isn't reported back through
                            // the pump's `ProcessingDone` path (it
                            // bails out before that fires), so emit
                            // it here so the FSM returns to Idle.
                            let _ = action_tx.send(HotkeyAction::ProcessingDone);
                        });
                    }
                    // Barge-in: stop the in-flight reply, then start a
                    // fresh assistant recording — sequentially, awaited
                    // inline. Crucially we do NOT emit `ProcessingDone`
                    // between the two (as the `StopAssistantPlayback`
                    // arm does): the FSM is already in
                    // `AssistantRecording` and a stray `ProcessingDone`
                    // would race it back to `Idle`, stranding the
                    // capture with no overlay and making the next press
                    // a no-op. Awaiting inline (rather than spawning)
                    // mirrors `StartAssistant` so the capture slot is
                    // populated before any release event is processed.
                    HotkeyEvent::RestartAssistant => {
                        o.on_assistant_stop().await;
                        if let Err(err) = o.on_assistant_hold_press().await {
                            warn!("assistant barge-in restart failed: {err:#}");
                            if let Some(t) = tray.as_ref().as_ref() {
                                t.set_state(TrayState::Idle);
                            }
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    // Full-duplex live conversation mode (F8 tap on a
                    // realtime backend). Awaited inline — like
                    // `StartAssistant` — so the persistent session handle
                    // is recorded before the next event (e.g. the
                    // exit-tap) is dequeued, avoiding an enter/exit race.
                    HotkeyEvent::EnterAssistantLive => {
                        #[cfg(feature = "realtime")]
                        o.on_assistant_live_enter().await;
                        #[cfg(not(feature = "realtime"))]
                        {
                            let _ = o;
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    HotkeyEvent::ExitAssistantLive => {
                        #[cfg(feature = "realtime")]
                        o.on_assistant_live_exit().await;
                        #[cfg(not(feature = "realtime"))]
                        {
                            let _ = o;
                            let _ = action_tx_ev.send(HotkeyAction::ProcessingDone);
                        }
                    }
                    // MCP tool events are generated by `fono mcp serve` (a
                    // separate process/command). The daemon acknowledges them
                    // for FSM state tracking but has no orchestrator action.
                    HotkeyEvent::McpToolStarted(_)
                    | HotkeyEvent::McpToolCancelled
                    | HotkeyEvent::McpToolDone => {}
                }
            }
        });
    }

    // Tracks nested MCP voice interactions over the lifetime of the
    // daemon. The `u32` is the recursion depth (0 = no MCP activity
    // active; >0 = inside `fono.listen` / `fono.speak` / `fono.confirm`).
    // The `TrayState` is the snapshot taken on the 0→1 transition so
    // we can restore exactly what was on screen before MCP took over.
    let mcp_activity: Arc<std::sync::Mutex<(u32, TrayState)>> =
        Arc::new(std::sync::Mutex::new((0, TrayState::Idle)));
    // Broadcast sender used to forward "Escape pressed while MCP is
    // listening" from the action dispatcher to the active
    // `McpActivityHold` connection handlers. Each hold handler
    // subscribes on entry and writes `Response::McpListenCancelled` to
    // the MCP server when a token arrives. Capacity 16 prevents slow
    // handlers from lagging behind on rapid presses; any lag just means
    // the oldest cancel gets dropped and the next one lands.
    let (mcp_cancel_tx, _mcp_cancel_rx) = tokio::sync::broadcast::channel::<()>(16);
    let mcp_cancel_tx: Arc<tokio::sync::broadcast::Sender<()>> = Arc::new(mcp_cancel_tx);

    // ---------------------------------------------------------------
    // Action dispatcher — drains HotkeyAction into the FSM. Also flips
    // the tray to Idle when the pipeline reports ProcessingDone.
    //
    // When `[interactive].enabled = true` and this build was compiled
    // with the `interactive` feature, incoming Hold/Toggle actions are
    // translated to their `Live*` variants so the FSM enters
    // `LiveDictating` and emits `StartLiveDictation` to the
    // orchestrator. The translation only fires when an orchestrator is
    // available — degraded mode (no orchestrator) skips it because
    // there is nothing to drive the live state through.
    // ---------------------------------------------------------------
    {
        let fsm = Arc::clone(&fsm);
        let tray = Arc::clone(&tray);
        let orch_for_dispatch = orchestrator.clone();
        let cancel_ctrl_disp = cancel_ctrl.clone();
        let mcp_activity_disp = Arc::clone(&mcp_activity);
        let mcp_cancel_tx_disp = Arc::clone(&mcp_cancel_tx);
        let wake_disp = wake.clone();
        tokio::spawn(async move {
            while let Some(action) = action_rx.recv().await {
                // Read `live_preview` straight from the orchestrator's
                // post-reload config so a tray-triggered switch into
                // Transcript style routes the very next hotkey press
                // through the live pipeline (and shows the overlay).
                // Capturing a startup `Arc<Config>` here would freeze
                // the routing decision and suppress the Transcript
                // overlay until a daemon restart.
                let live_preview_enabled =
                    orch_for_dispatch.as_ref().is_some_and(|o| o.live_preview());
                let action = translate_for_live_preview(action, live_preview_enabled);
                let new_state = fsm.lock().await.dispatch(action);
                tracing::debug!("hotkey: {action:?} -> {new_state:?}");
                // Suspend/resume the wake-word listener so the mic is held
                // only in Idle: any active/processing state drops the capture
                // stream, returning to Idle re-opens it.
                wake_disp.set_idle(crate::wake::should_listen(new_state));
                if matches!(action, HotkeyAction::ProcessingDone) {
                    if let Some(t) = tray.as_ref().as_ref() {
                        t.set_state(TrayState::Idle);
                    }
                }
                // Belt-and-braces: any transition back to Idle releases
                // the cancel-hotkey grab. The FSM-event consumer above
                // already handles the common Stop*/Cancel paths, but
                // the assistant's natural-completion path leaves
                // Thinking/Speaking via `ProcessingDone` alone and
                // emits no `HotkeyEvent`, so without this the Escape
                // grab would leak until the next cancel/barge-in. Done
                // state-based so future Idle-bound paths get the same
                // treatment for free.
                if new_state == FsmState::Idle {
                    if let Some(ctrl) = cancel_ctrl_disp.as_ref() {
                        let _ = ctrl.send(HotkeyControl::DisableCancel);
                    }
                }
                // Forward Escape to any active MCP listen sessions.
                // When the user presses Escape while an `McpActivityHold`
                // connection is open, broadcast a cancel token so the
                // hold handler writes `Response::McpListenCancelled` to
                // the MCP server's read half, aborting the current
                // `listen_once` call.
                if matches!(action, HotkeyAction::CancelPressed) {
                    let depth = mcp_activity_disp.lock().map(|g| g.0).unwrap_or(0);
                    if depth > 0 {
                        let _ = mcp_cancel_tx_disp.send(());
                    }
                }
            }
        });
    }

    // Every way of stopping the daemon (tray Quit, `fono` asking over IPC,
    // SIGTERM, Ctrl-C) ends the accept loop below the same way, so `run()`
    // returns and its destructors run: the mDNS goodbye, the listeners
    // closing, and the prompt cache writing itself to disk.
    let (shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel::<&'static str>();

    // ---------------------------------------------------------------
    // Tray menu actions -> hotkey actions / shutdown.
    // ---------------------------------------------------------------
    {
        let action_tx = action_tx.clone();
        let shutdown_tx = shutdown_tx.clone();
        let paths = paths.clone();
        let orch_for_tray = orchestrator.clone();
        // Snapshot the filtered backend lists for the tray dispatcher
        // so `UseStt(idx)` / `UsePolish(idx)` resolve to the same item the
        // user clicked (the indices come from the filtered submenu).
        let stt_backends_for_dispatch: Vec<_> =
            fono_core::providers::configured_stt_backends(&secrets, &config.stt.backend);
        // Cleanup / assistant / TTS dispatch lists mirror the tray's
        // filter exactly so a click resolves back to the same backend
        // the user saw. Rebuilt here because the active_provider
        // closure moved the original vectors when it was constructed.
        let llm_backends_for_dispatch: Vec<_> = fono_core::providers::configured_llm_backends(
            &secrets,
            &config.polish.backend,
            !config.polish.network.url.trim().is_empty(),
        );
        let assistant_backends_for_dispatch: Vec<_> = fono_core::providers::configured_llm_backends(
            &secrets,
            &config.assistant.backend,
            !config.assistant.network.url.trim().is_empty(),
        );
        let tts_backends_for_dispatch: Vec<_> = fono_core::providers::configured_tts_backends(
            &secrets,
            &config.tts.backend,
            config.tts.wyoming.as_ref().is_some_and(|w| !w.uri.trim().is_empty()),
        );
        let update_status_tray = Arc::clone(&update_status);
        let discovered_registry_for_dispatch = discovery_registry.clone();
        let local_wyoming_fullname_for_dispatch = local_wyoming_fullname(&config);
        let orchestrator_for_tray = orchestrator.clone();
        let wyoming_ctl_for_tray = wyoming_ctl.clone();
        let llm_ctl_for_tray = llm_ctl.clone();
        let web_ctl_for_tray = Arc::clone(&web_settings);
        let wake_tray = wake.clone();
        tokio::spawn(async move {
            loop {
                let ta = tokio::select! {
                    Some(ta) = tray_rx.recv() => ta,
                    Some(ta) = ipc_tray_rx.recv() => ta,
                    else => break,
                };
                debug!("tray action: {ta:?}");
                match ta {
                    TrayAction::ToggleRecording => {
                        let _ = action_tx.send(HotkeyAction::TogglePressed);
                    }
                    TrayAction::ToggleAssistant => {
                        let _ = action_tx.send(HotkeyAction::AssistantPressed);
                    }
                    TrayAction::Quit => {
                        let _ = shutdown_tx.send("quit from the tray");
                    }
                    TrayAction::ShowStatus => notify_last_transcription(&paths),
                    TrayAction::PasteHistory(idx) => paste_history_at(&paths, idx).await,
                    TrayAction::UseStt(idx) => {
                        // Box the future so its (Config-holding) stack
                        // frame lives on the heap, keeping the enclosing
                        // tray-dispatch async block under clippy's
                        // `large_stack_frames` threshold.
                        Box::pin(switch_stt_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            &stt_backends_for_dispatch,
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::UseDiscoveredStt(idx) => {
                        Box::pin(switch_discovered_stt_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            discovered_registry_for_dispatch.as_ref(),
                            local_wyoming_fullname_for_dispatch.as_deref(),
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::UsePolish(idx) => {
                        Box::pin(switch_llm_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            &llm_backends_for_dispatch,
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::UseAssistant(idx) => {
                        Box::pin(switch_assistant_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            &assistant_backends_for_dispatch,
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::UseTts(idx) => {
                        Box::pin(switch_tts_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            &tts_backends_for_dispatch,
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::ApplyUpdate | TrayAction::UpdateForGpuAcceleration => {
                        // Both actions land here. `apply_update_via_tray`
                        // re-runs the version+variant check against the
                        // host's current Vulkan probe; on a CPU binary
                        // with a usable GPU it naturally picks up the
                        // `fono-gpu` asset for the same tag. So a click
                        // on either menu item resolves to the right
                        // download for this hardware.
                        apply_update_via_tray(Arc::clone(&update_status_tray)).await;
                    }
                    TrayAction::SetSpeakOn(idx) => {
                        Box::pin(set_speak_on_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            discovered_registry_for_dispatch.as_ref(),
                            idx,
                        ))
                        .await;
                    }
                    TrayAction::SetSpeakOnVolume(percent) => {
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "speaker volume",
                            move |cfg| {
                                cfg.tts.speak_on_volume = (percent != 0).then_some(percent);
                            },
                        )
                        .await;
                    }
                    TrayAction::SetInputDevice(idx) => {
                        switch_input_device_via_tray(orch_for_tray.as_ref(), idx).await;
                    }
                    TrayAction::SetAutoMuteSystem(v) => {
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "auto_mute_system",
                            move |cfg| cfg.general.auto_mute_system = v,
                        )
                        .await;
                    }
                    TrayAction::SetAlsoCopyToClipboard(v) => {
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "also_copy_to_clipboard",
                            move |cfg| cfg.general.also_copy_to_clipboard = v,
                        )
                        .await;
                    }
                    TrayAction::SetStartupAutostart(v) => {
                        // Register with the session first; the saved
                        // flag only follows a registration that worked.
                        let set = tokio::task::spawn_blocking(move || {
                            crate::install::set_login_autostart(v)
                        })
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|r| r);
                        match set {
                            Ok(()) => {
                                apply_pref_via_tray(
                                    &paths,
                                    orch_for_tray.as_ref(),
                                    "startup_autostart",
                                    move |cfg| cfg.general.startup_autostart = v,
                                )
                                .await;
                            }
                            Err(e) => {
                                warn!("tray: startup_autostart update failed: {e:#}");
                                fono_core::notify::send(
                                    "Fono — could not change start on login",
                                    &format!("{e:#}"),
                                    "dialog-error",
                                    5_000,
                                    fono_core::notify::Urgency::Critical,
                                );
                            }
                        }
                    }
                    TrayAction::SetVadEnabled(v) => {
                        // The schema stores VAD as a string (`"energy"`,
                        // `"off"`, possibly more in the future); the tray
                        // exposes it as a boolean for menu legibility.
                        // Translate here. `"energy"` is the only enabled
                        // backend today (the RMS gate); a neural VAD is not
                        // wired yet and would get its own tray entry rather
                        // than bundling under this toggle.
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "vad_backend",
                            move |cfg| {
                                cfg.audio.vad_backend =
                                    if v { "energy".into() } else { "off".into() };
                            },
                        )
                        .await;
                    }
                    TrayAction::SetWakeWordEnabled(v) => {
                        // Persist the toggle, then reconcile the always-on
                        // listener live: enabling while Idle opens
                        // the capture stream, disabling drops it — no daemon
                        // restart. `apply_pref_via_tray` writes to disk and
                        // reloads the orchestrator; `wake_tray.reload()` then
                        // re-reads `[wakeword]` from disk and reconciles.
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "wakeword_enabled",
                            move |cfg| {
                                cfg.wakeword.enabled = v;
                                // First enable with no phrases configured:
                                // seed a sensible default so the toggle has
                                // an obvious, named effect rather than
                                // silently doing nothing. Until the clean
                                // `hey_fono` artifact ships we default to
                                // `hey_jarvis` → Assistant.
                                if v && cfg.wakeword.phrases.is_empty() {
                                    cfg.wakeword.phrases.push(fono_core::config::WakePhrase {
                                        model: "hey_jarvis".into(),
                                        threshold: 0.5,
                                        target: fono_core::config::WakeTarget::Assistant,
                                    });
                                }
                            },
                        )
                        .await;
                        wake_tray.reload();
                    }
                    TrayAction::SetAutoStopSilenceMs(ms) => {
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "auto_stop_silence_ms",
                            move |cfg| cfg.audio.auto_stop_silence_ms = ms,
                        )
                        .await;
                    }
                    TrayAction::SetWaveformStyle(idx) => {
                        let Some(style) = waveform_style_from_idx(idx) else {
                            warn!("tray SetWaveformStyle({idx}): out of range");
                            continue;
                        };
                        // The VU bar only renders in the Transcript style
                        // (`renderer.rs::redraw` gates it on
                        // `is_text_style(style)`). Pair the two settings so
                        // the tray switch leaves a coherent overlay:
                        // non-Transcript styles silently turn the bar off;
                        // Transcript revives it at `Simple` (the default).
                        // Users who want `Advanced` set it manually in
                        // `config.toml` after switching to Transcript.
                        let paired_bar =
                            if matches!(style, fono_core::config::WaveformStyle::Transcript) {
                                fono_core::config::VolumeBarMode::Simple
                            } else {
                                fono_core::config::VolumeBarMode::Off
                            };
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "overlay.style",
                            move |cfg| {
                                cfg.overlay.style = style;
                                cfg.overlay.volume_bar = paired_bar;
                            },
                        )
                        .await;
                    }
                    TrayAction::ToggleLanguage(idx) => {
                        let Some(code) = language_code_from_idx(idx) else {
                            warn!("tray ToggleLanguage({idx}): out of range");
                            continue;
                        };
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "languages",
                            move |cfg| {
                                if let Some(pos) =
                                    cfg.general.languages.iter().position(|c| c == code)
                                {
                                    cfg.general.languages.remove(pos);
                                } else {
                                    cfg.general.languages.push(code.to_string());
                                }
                            },
                        )
                        .await;
                    }
                    TrayAction::ClearLanguages => {
                        apply_pref_via_tray(
                            &paths,
                            orch_for_tray.as_ref(),
                            "languages",
                            move |cfg| cfg.general.languages.clear(),
                        )
                        .await;
                    }
                    TrayAction::OpenSettingsTui => {
                        open_settings_tui();
                    }
                    TrayAction::OpenSettingsWeb
                    | TrayAction::OpenWelcome
                    | TrayAction::OpenHistory
                    | TrayAction::OpenAssistantSettings => {
                        let fragment = match ta {
                            TrayAction::OpenWelcome => "#/welcome",
                            TrayAction::OpenHistory => "#/history",
                            TrayAction::OpenAssistantSettings => "#/settings/assistant",
                            _ => "",
                        };
                        // Box the future for the same large_stack_frames
                        // reason as the server toggles below.
                        Box::pin(open_settings_web_via_tray(
                            &paths,
                            &web_ctl_for_tray,
                            orchestrator_for_tray.as_ref(),
                            &wake_tray,
                            &llm_ctl_for_tray,
                            &wyoming_ctl_for_tray,
                            fragment,
                        ))
                        .await;
                    }
                    TrayAction::AssistantForget => {
                        if let Some(o) = orchestrator_for_tray.as_ref() {
                            o.on_assistant_forget().await;
                        }
                    }
                    TrayAction::ToggleAgentHandoff(agent_idx) => {
                        let paths_for_rows = paths.clone();
                        // Reloaded, so the assistant's next turn offers the
                        // agents as they now stand.
                        let orch = orchestrator_for_tray.as_ref();
                        Box::pin(apply_pref_via_tray(&paths, orch, "agent hand-off", move |cfg| {
                            let rows = tray_agent_rows(cfg, &paths_for_rows);
                            if let Some((name, row)) = rows.get(usize::from(agent_idx)) {
                                let on = row.handoff.unwrap_or(false);
                                crate::agent_jobs::switch(cfg, name, !on);
                            }
                        }))
                        .await;
                    }
                    TrayAction::StopAgentJobs => {
                        if let Some(jobs) = crate::agent_jobs::global() {
                            info!("tray: {}", jobs.stop().await);
                        }
                    }
                    TrayAction::ActivateLeftClick => {
                        // Left-click on the tray icon: surface the same
                        // contextual hint the wizard / status notification
                        // would. Not implemented; the click is accepted and
                        // logged so the tray backend has a stable target.
                        debug!("tray: ActivateLeftClick (no-op)");
                    }
                    TrayAction::ToggleMcpServer => {
                        // Toggle `[mcp.server].enabled` and persist.
                        match fono_core::Config::load(&paths.config_file()) {
                            Ok(mut cfg) => {
                                cfg.mcp.enabled = !cfg.mcp.enabled;
                                if let Err(e) = cfg.save(&paths.config_file()) {
                                    warn!("tray ToggleMcpServer: save failed: {e:#}");
                                } else {
                                    info!(enabled = cfg.mcp.enabled, "MCP toggled via tray");
                                }
                            }
                            Err(e) => warn!("tray ToggleMcpServer: load config failed: {e:#}"),
                        }
                    }
                    TrayAction::SetAgentVoice(agent_idx, voice_idx) => {
                        let Some(voice) =
                            fono_core::config::AgentVoice::ALL.get(usize::from(voice_idx)).copied()
                        else {
                            continue;
                        };
                        // No orchestrator reload: only the agents' own MCP
                        // servers read this, on their next tool call.
                        Box::pin(apply_pref_via_tray(&paths, None, "agent voice", move |cfg| {
                            if let Some(agent) =
                                cfg.mcp.agents.values_mut().nth(usize::from(agent_idx))
                            {
                                agent.voice = voice;
                            }
                        }))
                        .await;
                    }
                    TrayAction::ToggleAgentAskFirst(agent_idx) => {
                        Box::pin(apply_pref_via_tray(
                            &paths,
                            None,
                            "agent permissions",
                            move |cfg| {
                                if let Some(agent) =
                                    cfg.mcp.agents.values_mut().nth(usize::from(agent_idx))
                                {
                                    agent.ask_first = !agent.ask_first;
                                }
                            },
                        ))
                        .await;
                        let paths = paths.clone();
                        let synced = tokio::task::spawn_blocking(move || {
                            let cfg = fono_core::Config::load(&paths.config_file())?;
                            if let Some(name) = cfg.mcp.agents.keys().nth(usize::from(agent_idx)) {
                                crate::agent_connect::sync_tool_rules_for(&paths, name, &cfg);
                            }
                            anyhow::Ok(())
                        })
                        .await;
                        if let Ok(Err(e)) = synced {
                            warn!("tray: agent permissions: {e:#}");
                        }
                    }
                    TrayAction::ToggleWyomingServer => {
                        // Box the future so its (Config-holding) stack
                        // frame lives on the heap, keeping the enclosing
                        // tray-dispatch async block under clippy's
                        // `large_stack_frames` threshold.
                        Box::pin(toggle_wyoming_server_via_tray(
                            &paths,
                            &wyoming_ctl_for_tray,
                            orchestrator_for_tray.as_ref(),
                        ))
                        .await;
                    }
                    TrayAction::ToggleLlmServer => {
                        // Box the future so its (Config-holding) stack
                        // frame lives on the heap, keeping the enclosing
                        // tray-dispatch async block under clippy's
                        // `large_stack_frames` threshold.
                        Box::pin(toggle_llm_server_via_tray(
                            &paths,
                            &llm_ctl_for_tray,
                            orchestrator_for_tray.as_ref(),
                        ))
                        .await;
                    }
                }
            }
        });
    }

    // ---------------------------------------------------------------
    // IPC server
    // ---------------------------------------------------------------
    let listener = fono_ipc::bind_listener(&paths.ipc_socket()).context("bind IPC socket")?;
    // One floor for every `fono mcp serve` process: only one coding
    // agent session at a time may speak to the user or listen for them.
    let mcp_floor = Arc::new(crate::mcp_floor::Floor::default());
    // Jobs handed to coding agents. Reports wait for the same floor, so a
    // finished job is not read out over an agent that is talking.
    let agent_jobs = crate::agent_jobs::Jobs::new(agent_report_announcer(
        paths.clone(),
        Arc::clone(&fsm),
        Arc::clone(&mcp_floor),
        orchestrator.clone(),
    ));
    crate::agent_jobs::install(agent_jobs.clone());
    spawn_agent_tidier(agent_jobs.clone());
    let mut sigterm = TerminateSignal::install()?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("ctrl-c received; shutting down");
                break;
            }
            () = sigterm.recv() => {
                info!("SIGTERM received; shutting down");
                break;
            }
            Some(reason) = shutdown_rx.recv() => {
                info!("{reason}; shutting down");
                break;
            }
            accept = fono_ipc::accept(&listener) => {
                let stream = accept?;
                let fsm = Arc::clone(&fsm);
                let action_tx = action_tx.clone();
                let orch = orchestrator.clone();
                let registry = discovery_registry.clone();
                let tray_for_ipc = Arc::clone(&tray);
                let mcp_activity = Arc::clone(&mcp_activity);
                let mcp_floor = Arc::clone(&mcp_floor);
                let mcp_cancel_tx = Arc::clone(&mcp_cancel_tx);
                let cancel_ctrl_for_ipc = cancel_ctrl.clone();
                let wake_for_ipc = wake.clone();
                let paths_for_ipc = paths.clone();
                let shutdown_for_ipc = shutdown_tx.clone();
                let tray_actions_for_ipc = ipc_tray_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_client(
                        stream, fsm, action_tx, orch, registry, tray_for_ipc, mcp_activity,
                        mcp_floor, mcp_cancel_tx, cancel_ctrl_for_ipc, wake_for_ipc,
                        paths_for_ipc, shutdown_for_ipc, tray_actions_for_ipc,
                    )
                    .await
                    {
                        warn!("client error: {e}");
                    }
                });
            }
        }
    }

    // Unwinding can stall on a blocking task that never returns, and the
    // runtime waits for those when it is dropped. A stop request must still
    // stop the process, so give the destructors a bounded grace period.
    std::thread::spawn(|| {
        std::thread::sleep(SHUTDOWN_GRACE);
        warn!("shutdown did not finish within {SHUTDOWN_GRACE:?}; exiting now");
        std::process::exit(0);
    });
    // Agents Fono started end with it, rather than lingering as orphans.
    agent_jobs.shutdown().await;
    let _ = std::fs::remove_file(paths.ipc_socket());
    Ok(())
}

/// The "Coding agents" tray rows, each with the name it stands for: first
/// the agents Fono added its voice tools to, in `[mcp.agents]` order — the
/// order [`TrayAction::SetAgentVoice`] indexes — then every other agent the
/// assistant can hand work to.
fn tray_agent_rows(cfg: &Config, paths: &Paths) -> Vec<(String, fono_tray::AgentRow)> {
    use crate::agent_jobs::Standing;
    // Display name, and whether the agent keeps tool permission rules Fono
    // can manage (only those get the menu's checkbox).
    let registry = crate::agents::load_all(paths).unwrap_or_default();
    let listed = crate::agent_jobs::listed(cfg, paths);
    let default = listed.iter().find(|l| l.standing == Standing::On).map(|l| &l.agent.name);
    let handoff = |name: &str| {
        listed
            .iter()
            .find(|l| l.agent.name == name && l.standing != Standing::Missing)
            .map(|l| l.standing == Standing::On)
    };
    let mut rows: Vec<(String, fono_tray::AgentRow)> = cfg
        .mcp
        .agents
        .iter()
        .map(|(name, agent)| {
            let voice = fono_core::config::AgentVoice::ALL
                .iter()
                .position(|v| *v == agent.voice)
                .and_then(|i| u8::try_from(i).ok());
            let entry = registry.iter().find(|a| a.name == *name);
            let rules = entry
                .is_some_and(|a| !a.permissions_path.is_empty() && !a.permissions_allow.is_empty());
            let row = fono_tray::AgentRow {
                label: entry.map_or_else(|| name.clone(), |a| a.label().to_owned()),
                voice: Some(voice.unwrap_or(u8::MAX)),
                ask_first: rules.then_some(agent.ask_first),
                handoff: handoff(name),
                default: default == Some(name),
            };
            (name.clone(), row)
        })
        .collect();
    for l in &listed {
        if l.standing == Standing::Missing || cfg.mcp.agents.contains_key(&l.agent.name) {
            continue;
        }
        let row = fono_tray::AgentRow {
            label: l.agent.label.clone(),
            handoff: Some(l.standing == Standing::On),
            default: default == Some(&l.agent.name),
            ..fono_tray::AgentRow::default()
        };
        rows.push((l.agent.name.clone(), row));
    }
    rows
}

/// Where a job that outlived its turn goes: the conversation history, and
/// the speakers — or, when it cannot be said, a desktop notification. One
/// or the other, never both. A job the user stopped is only filed: they know.
fn agent_report_announcer(
    paths: Paths,
    fsm: Arc<Mutex<RecordingFsm>>,
    floor: Arc<crate::mcp_floor::Floor>,
    orchestrator: Option<Arc<SessionOrchestrator>>,
) -> crate::agent_jobs::Announce {
    Arc::new(move |report: crate::agent_jobs::Report| {
        let (paths, fsm, floor) = (paths.clone(), Arc::clone(&fsm), Arc::clone(&floor));
        let orchestrator = orchestrator.clone();
        Box::pin(async move {
            if let Some(o) = &orchestrator {
                o.record_agent_report(&report).await;
            }
            if !report.speak || say_agent_report(&paths, &fsm, &floor, &report).await {
                return;
            }
            fono_core::notify::send(
                &report.label,
                &report.spoken,
                if report.ok { "dialog-information" } else { "dialog-warning" },
                15_000,
                fono_core::notify::Urgency::Normal,
            );
        })
    })
}

/// How long a job report waits for the assistant to be free before it is
/// shown instead of said.
const REPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Say a job report once nothing else is: no recording, no reply, and no
/// coding agent mid-sentence. It does not wait out the gap between coding
/// agent sessions; it is not one. `false` when it was not said: no voice
/// configured, the assistant stayed busy for [`REPORT_WAIT`], or speaking
/// failed.
async fn say_agent_report(
    paths: &Paths,
    fsm: &Mutex<RecordingFsm>,
    floor: &Arc<crate::mcp_floor::Floor>,
    report: &crate::agent_jobs::Report,
) -> bool {
    let Ok(cfg) = fono_core::Config::load(&paths.config_file()) else { return false };
    if matches!(cfg.tts.backend, fono_core::config::TtsBackend::None) {
        return false;
    }
    let by = tokio::time::Instant::now() + REPORT_WAIT;
    let idle = || async { fsm.lock().await.state() == FsmState::Idle };
    let _floor = loop {
        if idle().await {
            let Ok(hold) = tokio::time::timeout_at(by, floor.interject()).await else {
                return false;
            };
            // A recording may have started while a coding agent finished.
            if idle().await {
                break hold;
            }
        }
        if tokio::time::Instant::now() >= by {
            warn!("the {} report waited too long to be said; showing it instead", report.label);
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    };
    let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
    // No daemon sockets: this is the daemon.
    match fono_mcp_server::voice_io::speak_text(&cfg, &secrets, &report.spoken, None, &[]).await {
        Ok(_) => true,
        Err(e) => {
            warn!("could not speak the {} report: {e:#}", report.label);
            false
        }
    }
}

/// Stop agent processes that have had nothing to do for
/// [`crate::agent_jobs::IDLE`].
fn spawn_agent_tidier(jobs: crate::agent_jobs::Jobs) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tick.tick().await;
            jobs.tidy(crate::agent_jobs::IDLE).await;
        }
    });
}

/// How long a clean shutdown may take before the process exits regardless.
/// Long enough for the prompt cache to write a multi-gigabyte conversation
/// to disk, well inside systemd's default 90 s stop timeout.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

/// SIGTERM as a future. `systemctl stop`, logout and system shutdown all send
/// it, so without a handler the process dies at once and skips the clean exit.
/// Never fires on platforms without Unix signals.
struct TerminateSignal(#[cfg(unix)] tokio::signal::unix::Signal);

impl TerminateSignal {
    fn install() -> Result<Self> {
        #[cfg(unix)]
        {
            let kind = tokio::signal::unix::SignalKind::terminate();
            Ok(Self(tokio::signal::unix::signal(kind).context("install SIGTERM handler")?))
        }
        #[cfg(not(unix))]
        {
            Ok(Self())
        }
    }

    async fn recv(&mut self) {
        #[cfg(unix)]
        if self.0.recv().await.is_some() {
            return;
        }
        std::future::pending::<()>().await;
    }
}

#[allow(clippy::cognitive_complexity, clippy::too_many_lines)]
fn print_banner(paths: &Paths, config: &Config, verbosity: Verbosity) {
    let config_path = paths.config_file();
    let config_present = config_path.exists();
    let graphical = crate::is_graphical_session();
    info!(
        "Fono v{} starting — stt={:?} polish={:?} tray={}",
        env!("CARGO_PKG_VERSION"),
        config.stt.backend,
        config.polish.backend,
        if !graphical {
            "headless"
        } else if cfg!(feature = "tray") {
            "enabled"
        } else {
            "not compiled"
        }
    );
    // [overlay] visibility — always emitted, even on slim builds
    // where the streaming pipeline is compiled out, so the user can
    // diagnose "I picked Transcript style and nothing happened"
    // without turning on debug logging.
    #[cfg(feature = "interactive")]
    {
        info!(
            "live preview : {} (style={:?})",
            if config.live_preview() { "enabled" } else { "disabled" },
            config.overlay.style,
        );
    }
    #[cfg(not(feature = "interactive"))]
    {
        if config.live_preview() {
            warn!(
                "live preview : not compiled in (rebuild with `--features interactive`); \
                 `[overlay].style = \"transcript\"` in config will be ignored"
            );
        }
        // Else: silent. A slim build with a passive waveform style
        // is a fully-supported configuration; no log line needed.
    }
    debug!("variant      : {}", crate::variant::VARIANT.label());
    info!("hw accel     : {}", hardware_acceleration_summary());
    if let Some(why) = fono_core::hwcheck::local_models_unsupported() {
        warn!("local models : off, {why}");
    }
    info!("vulkan probe : {}", fono_core::vulkan_probe::probe().summary_line());
    // Surface what the OS thinks the user's languages are so users
    // can sanity-check the wizard's auto-selection and catch
    // misconfigurations (e.g. `LANG=en_US` on a Romanian box). Best
    // effort — the line is suppressed when nothing was detected so
    // headless CI / containerised runs stay quiet. Configured
    // `general.languages` is the source of truth at runtime; this is
    // informational only.
    if let Some(summary) = fono_core::locale::format_detection_summary(
        &fono_core::locale::detect_user_languages_ranked(),
    ) {
        info!("languages    : {summary}");
    }
    debug!(
        "config       : {} ({})",
        config_path.display(),
        if config_present { "loaded" } else { "absent — using defaults" }
    );
    debug!("secrets      : {}", paths.secrets_file().display());
    debug!("history db   : {}", paths.history_db().display());
    debug!("models/whisper: {}", paths.whisper_models_dir().display());
    debug!("models/polish   : {}", paths.polish_models_dir().display());
    debug!("cache        : {}", paths.cache_dir.display());
    debug!("state        : {}", paths.state_dir.display());
    debug!("ipc socket   : {}", paths.ipc_socket().display());
    debug!("log level    : {verbosity:?}  (override with FONO_LOG=...)");
    debug!(
        "tray icon    : {}",
        if !graphical {
            "skipped (headless: no graphical session)"
        } else if cfg!(feature = "tray") {
            "enabled"
        } else {
            "not compiled in (rebuild with `--features tray`)"
        }
    );
    debug!(
        "hotkeys      : dictation={}  assistant={}  cancel={}  (short=toggle, long=hold)",
        config.hotkeys.dictation, config.hotkeys.assistant, config.hotkeys.cancel,
    );
    debug!("stt backend  : {:?}  (local model: {})", config.stt.backend, config.stt.local.model);
    debug!("polish backend  : {:?}  (enabled={})", config.polish.backend, config.polish.enabled);
    debug!("inject       : also_copy_to_clipboard={}", config.general.also_copy_to_clipboard);
    // Probe and print which inject + clipboard tools are detected, so
    // users immediately see whether they have a working delivery path.
    // Note: fono-inject's native `arboard` clipboard path is always
    // available regardless of which external CLI tools are present,
    // so this probe is purely informational — we never fail closed.
    let injector = fono_inject::Injector::detect();
    let clipboard_tool = ["wl-copy", "xclip", "xsel"]
        .iter()
        .find(|t| which_in_path(t).is_some())
        .copied()
        .unwrap_or("none (using native arboard)");
    debug!("delivery     : key-injector={injector:?}  clipboard-tool={clipboard_tool}");
    if matches!(injector, fono_inject::Injector::None) {
        #[cfg(target_os = "linux")]
        {
            let session = crate::install::Session::detect();
            let recommendation = session.recommend_injector();
            // On GNOME-Wayland, clipboard-only is the *intended* default
            // (see crates/fono-inject/src/inject.rs `detect_auto`). It's
            // not a degraded mode; log it calmly. On every other session
            // a missing injector is genuinely something to flag.
            if matches!(session, crate::install::Session::GnomeWayland) {
                tracing::info!(
                    "inject       : clipboard delivery (GNOME-Wayland default). {recommendation}"
                );
            } else {
                warn!(
                    "no auto-typing backend available on this session — dictation will land \
                     on the clipboard; press Ctrl+V or Shift+Insert to paste. {recommendation}"
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        warn!(
            "no auto-typing backend available — dictation will land on the clipboard; \
             paste it with Cmd+V"
        );
    }
    // macOS permissions onboarding: CGEventPost silently drops events
    // without the Accessibility grant, so probe instead of injecting
    // and hoping. In a graphical session the
    // prompting variant raises the native system dialog (deep link to
    // the right Settings pane); macOS shows it at most once per app
    // identity, so this is idempotent across daemon restarts. Headless
    // there is nowhere to show a dialog — log the command instead.
    if fono_inject::accessibility_trusted() == Some(false) {
        let prompted =
            crate::is_graphical_session() && fono_inject::accessibility_prompt().unwrap_or(false);
        if !prompted {
            warn!(
                "accessibility: not granted — fono cannot type for you yet (dictation \
                 falls back to the clipboard; paste with Cmd+V). Flip the Fono toggle \
                 once under System Settings → Privacy & Security → Accessibility, or \
                 run: open \"{}\"",
                fono_inject::ACCESSIBILITY_SETTINGS_URL
            );
        }
    }
}

/// Apply the user's `[inject].backend` config setting as a process-
/// wide `FONO_INJECT_BACKEND` env var, so `fono_inject::Injector::detect()`
/// observes the override. Leaves the env untouched when the value is
/// `"auto"` (or empty), preserving any shell-side debug override.
/// This is called once at daemon startup and again after every config
/// reload so `fono use inject …` takes effect without a restart.
pub(crate) fn apply_inject_backend_env(inject: &fono_core::config::Inject) {
    let v = inject.backend.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("auto") {
        // Leave whatever the user set in their shell (if anything)
        // alone — that's the documented debug-override channel.
        return;
    }
    // SAFETY: setting process env from a single-threaded startup path.
    // The daemon binary calls this before spawning any worker threads
    // that read inject env, and again on reload from a single tokio
    // task. fono-inject reads the env at each `Injector::detect()`,
    // so no thread-vs-env races exist.
    std::env::set_var("FONO_INJECT_BACKEND", v);
}

fn which_in_path(tool: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for p in std::env::split_paths(&path) {
        let c = p.join(tool);
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

/// One-line summary of the hardware acceleration this binary will use,
/// emitted at `info` level on every daemon start so users immediately
/// see whether their machine is running with the expected accelerator.
///
/// `whisper-rs` and `llama-cpp-2` share a single statically-linked
/// `ggml` (the duplicate-symbol collision is resolved by
/// `-Wl,--allow-multiple-definition` in `.cargo/config.toml`); whatever
/// accelerator backends are compiled into either crate are therefore
/// exercised by both engines. Today the default ship build is CPU-only
/// — the line is `CPU AVX2+FMA+F16C` on a typical x86_64 laptop. When
/// GPU accelerator features land in `fono-stt`/`fono-polish` the matching
/// `cfg(feature = …)` blocks below light up, e.g. `CUDA + CPU AVX2`.
// `vec_init_then_push`: with exactly one accel feature enabled clippy
// sees a `Vec::new()` immediately followed by a single `push`, but the
// list is deliberately assembled by independent `cfg` arms below and
// cannot be expressed as a `vec![]` literal.
#[allow(clippy::vec_init_then_push)]
fn hardware_acceleration_summary() -> String {
    // `mut` is required when any of the cfg(feature = "accel-*") arms
    // below are active. On the default CPU-only build none fire, hence
    // the allow.
    #[allow(unused_mut)]
    let mut accels: Vec<&'static str> = Vec::new();

    // GPU / accelerator backends — pulled in via opt-in cargo features
    // on `fono-stt` / `fono-polish`. Both crates consume the same ggml,
    // so a single compile-time feature flag enables the backend for
    // STT + LLM in lockstep. The cfg blocks here mirror the feature
    // graph and are no-ops on the default CPU-only build.
    #[cfg(feature = "accel-cuda")]
    accels.push("CUDA");
    #[cfg(feature = "accel-metal")]
    accels.push("Metal");
    #[cfg(feature = "accel-vulkan")]
    accels.push("Vulkan");
    #[cfg(feature = "accel-rocm")]
    accels.push("ROCm/HIP");
    #[cfg(feature = "accel-coreml")]
    accels.push("CoreML");
    #[cfg(feature = "accel-openblas")]
    accels.push("OpenBLAS");

    // CPU SIMD probe is runtime — even an AVX2-compiled binary has to
    // report honestly when run on an older CPU. ggml internally falls
    // back along the same path; this string just tells the user which
    // kernels will actually be picked.
    let cpu = cpu_simd_summary();
    let mut parts: Vec<String> = accels.into_iter().map(String::from).collect();
    parts.push(format!("CPU {cpu}"));
    parts.join(" + ")
}

/// Best-effort summary of the host CPU's SIMD feature set. Used by
/// [`hardware_acceleration_summary`] to tell users which kernels ggml
/// will pick on their machine.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn cpu_simd_summary() -> String {
    let mut feats: Vec<&'static str> = Vec::new();
    if std::is_x86_feature_detected!("avx512f") {
        feats.push("AVX512");
    } else if std::is_x86_feature_detected!("avx2") {
        feats.push("AVX2");
    } else if std::is_x86_feature_detected!("avx") {
        feats.push("AVX");
    } else if std::is_x86_feature_detected!("sse4.2") {
        feats.push("SSE4.2");
    } else {
        feats.push("baseline");
    }
    if std::is_x86_feature_detected!("fma") {
        feats.push("FMA");
    }
    if std::is_x86_feature_detected!("f16c") {
        feats.push("F16C");
    }
    feats.join("+")
}

#[cfg(target_arch = "aarch64")]
fn cpu_simd_summary() -> String {
    // aarch64 always has NEON; report the optional dot-product +
    // fp16 extensions when present, since ggml's arm64 kernels
    // pick them up. `mut` is only needed when one of the cfg-gated
    // pushes below is active; the portable baseline (no DotProd /
    // no FP16 in `target_feature`) leaves `feats` untouched, so
    // suppress the conditional `unused_mut` warning.
    #[allow(unused_mut)]
    let mut feats: Vec<&'static str> = vec!["NEON"];
    #[cfg(target_feature = "dotprod")]
    feats.push("DotProd");
    #[cfg(target_feature = "fp16")]
    feats.push("FP16");
    feats.join("+")
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
fn cpu_simd_summary() -> String {
    std::env::consts::ARCH.to_string()
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments, clippy::cognitive_complexity)]
async fn handle_client(
    mut stream: fono_ipc::Stream,
    fsm: Arc<Mutex<RecordingFsm>>,
    action_tx: mpsc::UnboundedSender<HotkeyAction>,
    orchestrator: Option<Arc<SessionOrchestrator>>,
    discovery_registry: Option<fono_net::discovery::Registry>,
    tray: Arc<Option<Tray>>,
    mcp_activity: Arc<std::sync::Mutex<(u32, TrayState)>>,
    mcp_floor: Arc<crate::mcp_floor::Floor>,
    mcp_cancel_tx: Arc<tokio::sync::broadcast::Sender<()>>,
    cancel_ctrl: Option<fono_hotkey::HotkeyControlSender>,
    wake: crate::wake::WakeHandle,
    paths: Paths,
    shutdown_tx: mpsc::UnboundedSender<&'static str>,
    tray_actions: mpsc::UnboundedSender<TrayAction>,
) -> Result<()> {
    let req: Request = read_frame(&mut stream).await?;
    // Read live-preview from the orchestrator's post-reload config
    // snapshot (rather than a startup-time `Arc<Config>` capture) so
    // a tray-triggered switch into Transcript style takes effect on
    // the very next IPC press — see the action dispatcher above for
    // the same rationale.
    let live_preview_enabled = orchestrator.as_ref().is_some_and(|o| o.live_preview());
    let send_translated = |a: HotkeyAction| {
        let _ = action_tx.send(translate_for_live_preview(a, live_preview_enabled));
    };
    let resp = match req {
        Request::Toggle => {
            send_translated(HotkeyAction::TogglePressed);
            Response::Ok
        }
        Request::HoldPress => {
            send_translated(HotkeyAction::HoldPressed);
            Response::Ok
        }
        Request::HoldRelease => {
            send_translated(HotkeyAction::HoldReleased);
            Response::Ok
        }
        Request::PasteLast => {
            if let Some(o) = orchestrator.as_ref() {
                o.on_paste_last().await;
            }
            Response::Ok
        }
        Request::Status => {
            let state = fsm.lock().await.state();
            let active = orchestrator.as_ref().map_or_else(
                || "(degraded — no orchestrator)".to_string(),
                |o| {
                    let (s, l) = o.active_backends();
                    format!("stt={s} polish={l}")
                },
            );
            Response::Text(format!("fono daemon running; fsm={state:?}; {active}"))
        }
        Request::Reload => {
            // Provider-switching plan task S11. Re-reads config + secrets
            // and atomically swaps the orchestrator's STT/LLM.
            match orchestrator.as_ref() {
                Some(o) => match o.reload().await {
                    Ok(summary) => {
                        // Reconcile the wake-word listener against the freshly
                        // reloaded `[wakeword]` config (live reload).
                        wake.reload();
                        Response::Text(summary)
                    }
                    Err(e) => Response::Error(format!("reload failed: {e:#}")),
                },
                None => Response::Error(
                    "daemon is in degraded mode (no orchestrator); cannot reload".into(),
                ),
            }
        }
        Request::Doctor => match run_doctor(paths.clone(), orchestrator.clone()).await {
            Ok(report) => Response::Text(report.render_plain()),
            Err(e) => Response::Error(format!("doctor failed: {e:#}")),
        },
        Request::ListDiscovered => {
            let peers = discovery_registry.as_ref().map(snapshot_discovered).unwrap_or_default();
            Response::Discovered(peers)
        }
        Request::SpeakOn => {
            let config_path = paths.config_file();
            let speaker = tokio::task::spawn_blocking(move || {
                let tts = fono_core::Config::load(&config_path).ok()?.tts;
                Some((tts.speak_on?, tts.speak_on_volume))
            })
            .await
            .ok()
            .flatten();
            Response::SpeakOn(speaker.map(|(s, volume)| fono_ipc::NetworkSpeaker {
                kind: s.kind.as_str().into(),
                name: s.name,
                id: s.id,
                address: s.address,
                members: s.members,
                volume,
            }))
        }
        Request::AssistantHoldPress => match orchestrator.as_ref() {
            Some(o) => match o.on_assistant_hold_press().await {
                Ok(()) => Response::Ok,
                Err(e) => Response::Error(format!("assistant start failed: {e:#}")),
            },
            None => Response::Error("daemon is in degraded mode (no orchestrator)".into()),
        },
        Request::AssistantHoldRelease => match orchestrator.as_ref() {
            Some(o) => {
                o.on_assistant_hold_release().await;
                Response::Ok
            }
            None => Response::Error("daemon is in degraded mode (no orchestrator)".into()),
        },
        Request::AssistantStop => match orchestrator.as_ref() {
            Some(o) => {
                o.on_assistant_stop().await;
                Response::Ok
            }
            None => Response::Error("daemon is in degraded mode (no orchestrator)".into()),
        },
        Request::AssistantToggle => {
            // Through the state machine, as a key press is: the first press
            // starts capture, the next ends it and runs the reply.
            send_translated(HotkeyAction::AssistantPressed);
            Response::Ok
        }
        Request::AssistantForget => match orchestrator.as_ref() {
            Some(o) => {
                o.on_assistant_forget().await;
                Response::Ok
            }
            None => Response::Error("daemon is in degraded mode (no orchestrator)".into()),
        },
        Request::Cancel => {
            // Route through the FSM so its state stays in sync. The
            // FSM's `CancelPressed` arm covers every active state
            // (Recording, LiveDictating, AssistantRecording,
            // AssistantThinking, AssistantSpeaking) and emits the
            // matching `HotkeyEvent::Cancel` /
            // `StopAssistantPlayback`, which the event consumer
            // already dispatches to `orch.on_cancel()` /
            // `orch.on_assistant_stop()` plus `DisableCancel`. Going
            // straight to the orchestrator instead would leave the
            // FSM stuck in Recording, so the next F7 press would
            // transition Recording → Processing (a no-op stop) and
            // the *second* F7 would be the one that actually starts
            // a new recording — the user-visible "F7 twice" bug.
            send_translated(HotkeyAction::CancelPressed);
            Response::Ok
        }
        Request::McpActivityStart { phase } => {
            handle_mcp_activity_start(
                &mcp_activity,
                tray.as_ref().as_ref(),
                phase,
                cancel_ctrl.as_ref(),
            );
            Response::Ok
        }
        Request::McpActivityEnd => {
            handle_mcp_activity_end(&mcp_activity, tray.as_ref().as_ref(), cancel_ctrl.as_ref());
            Response::Ok
        }
        Request::McpActivityHold { phase } => {
            // Persistent-connection hold: increment depth (flip tray on
            // 0→1), ack the client, then wait for either a cancel broadcast
            // or EOF from the client side. On EOF (clean exit or Ctrl-C
            // kill of the MCP server) the depth is decremented and the
            // tray is restored. If the user presses Escape while we're
            // in here, the broadcast fires and we forward
            // `Response::McpListenCancelled` so the MCP server's polling
            // loop can abort `listen_once`.
            use tokio::io::AsyncReadExt as _;
            handle_mcp_activity_start(
                &mcp_activity,
                tray.as_ref().as_ref(),
                phase,
                cancel_ctrl.as_ref(),
            );
            write_frame(&mut stream, &Response::Ok).await?;
            // Subscribe before the loop so we don't miss a cancel fired
            // between the Ok ack and the first iteration.
            let mut cancel_rx = mcp_cancel_tx.subscribe();
            // Split so we can read for EOF while also writing cancel signals.
            let (mut read_half, mut write_half) = fono_ipc::split_stream(stream);
            let mut eof_buf = [0u8; 1];
            loop {
                tokio::select! {
                    // Cancel broadcast from the action dispatcher (Escape key).
                    result = cancel_rx.recv() => {
                        match result {
                            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                debug!(
                                    target: "fono::daemon",
                                    "MCP hold: forwarding cancel to MCP server"
                                );
                                if let Err(e) =
                                    write_frame(&mut write_half, &Response::McpListenCancelled)
                                        .await
                                {
                                    debug!(
                                        target: "fono::daemon",
                                        error = %e,
                                        "MCP hold: cancel write failed (client gone?)",
                                    );
                                    break;
                                }
                                // Keep looping — wait for the client to
                                // finish its listen and close the connection.
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                    // EOF / error from the MCP server side means it's done.
                    result = read_half.read(&mut eof_buf) => {
                        let _ = result;
                        break;
                    }
                }
            }
            handle_mcp_activity_end(&mcp_activity, tray.as_ref().as_ref(), cancel_ctrl.as_ref());
            return Ok(());
        }
        Request::McpSpeakAcquire { session, skippable } => {
            // The floor is held for as long as the client keeps this
            // connection open; closing it (or crashing) releases it.
            use tokio::io::AsyncReadExt as _;
            let Some(_hold) = mcp_floor.acquire(&session, skippable).await else {
                write_frame(&mut stream, &Response::McpFloorBusy).await?;
                return Ok(());
            };
            write_frame(&mut stream, &Response::Ok).await?;
            let mut buf = [0u8; 1];
            // Loop because a well-behaved client only closes the
            // socket, but a buggy one might write stray bytes; we
            // keep holding the floor until EOF / error either way.
            loop {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            return Ok(());
        }
        Request::OpenSettings => {
            // Handled where the tray's own Settings item is, which starts
            // the settings listener when it is not running yet.
            if tray_actions.send(TrayAction::OpenSettingsWeb).is_ok() {
                Response::Ok
            } else {
                Response::Error("the settings page cannot be opened from here".into())
            }
        }
        Request::Shutdown => {
            // Reply first: the installers wait for this answer before they
            // replace the binary and start the new daemon.
            write_frame(&mut stream, &Response::Ok).await?;
            let _ = shutdown_tx.send("shutdown requested over IPC");
            return Ok(());
        }
    };
    write_frame(&mut stream, &resp).await?;
    Ok(())
}

/// Handle a `Request::McpActivityStart`. Increments the depth
/// counter; on the 0→1 transition, snapshots the tray's current
/// state into the shared mutex and flips it to amber
/// ([`TrayState::Processing`]). Nested starts only bump the counter
/// — they do not re-snapshot, so the eventual restore picks up
/// whatever the tray showed before the *outermost* MCP span began.
#[allow(clippy::significant_drop_tightening)]
fn handle_mcp_activity_start(
    state: &std::sync::Mutex<(u32, TrayState)>,
    tray: Option<&Tray>,
    phase: McpPhase,
    cancel_ctrl: Option<&fono_hotkey::HotkeyControlSender>,
) {
    let mut g = state.lock().expect("mcp_activity lock poisoned");
    let (depth, baseline) = &mut *g;
    if *depth == 0 {
        let snapshot = tray.map_or(TrayState::Idle, Tray::state);
        *baseline = snapshot;
        if let Some(t) = tray {
            t.set_state(TrayState::Processing);
        }
        // Grab the Escape key so the user can cancel the MCP listen
        // even though the FSM is Idle (no F7 dictation active).
        if let Some(ctrl) = cancel_ctrl {
            let _ = ctrl.send(fono_hotkey::HotkeyControl::EnableCancel);
        }
        info!(
            ?phase,
            prev_state = ?snapshot,
            "MCP activity started; tray flipped to amber",
        );
    } else {
        info!(?phase, depth = *depth, "MCP activity start (nested)");
    }
    *depth = depth.saturating_add(1);
}

/// Handle a `Request::McpActivityEnd`. Decrements the depth counter;
/// on →0 restores the tray baseline iff the tray is still showing
/// the amber state we last set. If another writer (FSM event
/// consumer, tray dispatcher) has moved the tray in the interim, we
/// leave it alone — last-writer-wins by design. Calls with
/// depth already 0 are ignored with a `debug` log; the IPC layer
/// has no way to know whether the matching Start was lost in
/// transit, so being lenient avoids spurious tray flips on noisy
/// links.
#[allow(clippy::significant_drop_tightening)]
fn handle_mcp_activity_end(
    state: &std::sync::Mutex<(u32, TrayState)>,
    tray: Option<&Tray>,
    cancel_ctrl: Option<&fono_hotkey::HotkeyControlSender>,
) {
    let mut g = state.lock().expect("mcp_activity lock poisoned");
    let (depth, baseline) = &mut *g;
    if *depth == 0 {
        debug!("MCP activity end received with depth=0; ignoring (unmatched Start?)");
        return;
    }
    *depth -= 1;
    if *depth == 0 {
        // Release the Escape grab now that no MCP listen is active.
        if let Some(ctrl) = cancel_ctrl {
            let _ = ctrl.send(fono_hotkey::HotkeyControl::DisableCancel);
        }
        if let Some(t) = tray {
            let current = t.state();
            if current == TrayState::Processing {
                t.set_state(*baseline);
                info!(restored_state = ?*baseline, "MCP activity ended; tray restored");
            } else {
                debug!(
                    current_state = ?current,
                    baseline = ?*baseline,
                    "MCP activity ended; another writer owns the tray — skipping restore",
                );
            }
        }
    }
}

/// Pop a desktop notification with the most recent transcription's
/// raw STT output and cleaned LLM output. Used by the tray
/// "Show last transcription" entry.
fn notify_last_transcription(paths: &Paths) {
    let db = match fono_core::history::HistoryDb::open(&paths.history_db()) {
        Ok(d) => d,
        Err(e) => {
            warn!("tray: cannot open history db: {e:#}");
            return;
        }
    };
    let rows = match db.recent(1) {
        Ok(r) => r,
        Err(e) => {
            warn!("tray: history query failed: {e:#}");
            return;
        }
    };
    let body = rows.first().map_or_else(
        || "(no transcriptions yet)".to_string(),
        |t| {
            let cleaned = t.cleaned.as_deref().unwrap_or("(no polish)");
            format!(
                "raw    : {}\ncleaned: {}\nstt={}  polish={}",
                truncate(&t.raw, 240),
                truncate(cleaned, 240),
                t.stt_backend.as_deref().unwrap_or("?"),
                t.polish_backend.as_deref().unwrap_or("none"),
            )
        },
    );
    fono_core::notify::send(
        "Fono — last transcription",
        &body,
        "audio-input-microphone",
        8_000,
        fono_core::notify::Urgency::Normal,
    );
    // Always log the transcription too so it's recoverable from logs
    // when notifications are unavailable.
    debug!("last transcription notify body:\n{body}");
}

/// Surface a desktop notification when starting the recording
/// pipeline fails. The most common cause on a modern Linux desktop is
/// the PipeWire client tools not being installed; detect that and tell
/// the user to install them via their distro's package manager. For
/// any other failure, fall back to surfacing the underlying error text.
fn notify_recording_failure(err: &anyhow::Error) {
    let raw = format!("{err:#}");
    let body = if raw.contains("no usable capture tool")
        || raw.contains("pw-cat")
        || raw.contains("parec")
        || raw.contains("PulseAudio")
    {
        "No audio capture tool found. Install your distro's PipeWire \
         client tools (commonly `pipewire-bin` or `pipewire`)."
            .to_string()
    } else if raw.contains("audio capture") {
        format!(
            "Audio capture failed to start. Check your microphone input device.\n\nDetails: {raw}"
        )
    } else {
        format!("Recording could not start.\n\n{raw}")
    };
    fono_core::notify::send(
        "Fono — recording failed",
        &body,
        "microphone-sensitivity-muted",
        15_000,
        fono_core::notify::Urgency::Critical,
    );
}

/// Open a URL in the default browser, with the launcher each platform
/// has: `xdg-open`, `open` or `explorer`. Also used by
/// `fono config web` (`crate::cli`).
pub(crate) fn open_url(url: &str) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    match std::process::Command::new(cmd).arg(url).spawn() {
        Ok(_) => info!("opened {url} via {cmd}"),
        Err(e) => warn!("failed to spawn {cmd} for {url}: {e:#}"),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// Re-paste the i-th most recent transcription (0 = newest) via the
/// best available injection backend, falling through to the clipboard
/// when key injection isn't possible. Triggered from the tray's
/// "Recent transcriptions" submenu.
async fn paste_history_at(paths: &Paths, idx: usize) {
    let db = match fono_core::history::HistoryDb::open(&paths.history_db()) {
        Ok(d) => d,
        Err(e) => {
            warn!("paste_history: cannot open db: {e:#}");
            return;
        }
    };
    // recent() returns newest-first up to limit; ask for idx+1 so the
    // last element of the result is what we want.
    let rows = match db.recent(idx + 1) {
        Ok(r) => r,
        Err(e) => {
            warn!("paste_history: query failed: {e:#}");
            return;
        }
    };
    let Some(row) = rows.get(idx) else {
        warn!("paste_history: slot {idx} is empty");
        return;
    };
    let text = row.cleaned.clone().unwrap_or_else(|| row.raw.clone());
    if text.is_empty() {
        warn!("paste_history: slot {idx} is empty string");
        return;
    }
    // Run inject on the blocking pool so we don't trip cpal/tokio rules.
    let outcome = tokio::task::spawn_blocking(move || fono_inject::type_text_with_outcome(&text))
        .await
        .ok()
        .and_then(std::result::Result::ok);
    match outcome {
        Some(fono_inject::InjectOutcome::Typed(b)) => {
            info!("paste_history[{idx}]: typed via {b}");
        }
        Some(fono_inject::InjectOutcome::Clipboard(t)) => {
            info!("paste_history[{idx}]: copied to clipboard via {t} (paste with Ctrl+V)");
            fono_core::notify::send(
                "Fono — copied to clipboard",
                &format!("Press Ctrl+V to paste (via {t})"),
                "edit-paste",
                4_000,
                fono_core::notify::Urgency::Low,
            );
        }
        None => {
            warn!("paste_history[{idx}]: no inject backend and no clipboard tool available");
        }
    }
}

/// Switch the active STT backend from the tray submenu and trigger a
/// hot-reload of the orchestrator. Same code path as `fono use stt …`.
///
/// Special case: switching **to Local** when the configured whisper
/// model is missing kicks off an auto-download in this same task —
/// surfacing "downloading…" / "ready" / "failed" notifications — and
/// only reloads the orchestrator once the file is on disk. The reload
/// would otherwise fail with "model file not found" and leave the user
/// stuck on a broken backend.
async fn switch_stt_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    backends: &[fono_core::config::SttBackend],
    idx: u8,
) {
    let Some(backend) = backends.get(idx as usize) else {
        warn!("tray UseStt({idx}): out of range (max={})", backends.len());
        return;
    };
    let label = fono_core::providers::stt_backend_str(backend);
    let config_path = paths.config_file();
    let backend_clone = backend.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        crate::cli::set_active_stt(&mut cfg, backend_clone);
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            info!("tray: switched STT to {label}");
            if matches!(backend, fono_core::config::SttBackend::Local)
                && !ensure_local_stt_with_notify(paths).await
            {
                return;
            }
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: STT reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — STT reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
            // Success toast removed: user just clicked the tray menu;
            // the tray label updates to reflect the change.
        }
        Ok(Err(e)) => {
            warn!("tray: STT switch failed: {e:#}");
            fono_core::notify::send(
                "Fono — STT switch failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: STT switch task join error: {e}"),
    }
}

fn remote_wyoming_uri(peer: &fono_net::discovery::DiscoveredPeer) -> String {
    peer.address.map_or_else(
        || format!("tcp://{}:{}", peer.hostname.trim_end_matches('.'), peer.port),
        |addr| match addr {
            std::net::IpAddr::V4(v4) => format!("tcp://{v4}:{}", peer.port),
            std::net::IpAddr::V6(v6) => format!("tcp://[{v6}]:{}", peer.port),
        },
    )
}

/// Render the tray TTS submenu label for a backend.
///
/// At v0.8 every backend in this submenu other than the local options
/// is a cloud provider, so the redundant `(cloud, ...)` prefix is
/// dropped from the suffix. Backends whose API key is missing are
/// rendered with the [`crate::tray_label::DISABLED_SENTINEL`] prefix
/// so the tray builder shows them greyed-out; the user clicks the
/// wizard / `fono keys add` flow to enable them. Falls back to the
/// canonical backend id when a backend has no catalogue entry
/// (None / Piper / Wyoming).
fn tts_menu_label(b: &fono_core::config::TtsBackend, secrets: &fono_core::Secrets) -> String {
    use fono_core::config::TtsBackend;
    let canonical = fono_core::providers::tts_backend_str(b);
    match b {
        TtsBackend::None => "Off (disabled)".to_string(),
        TtsBackend::Wyoming => "Wyoming (local)".to_string(),
        TtsBackend::Local => "Local voice".to_string(),
        TtsBackend::OpenAI
        | TtsBackend::Groq
        | TtsBackend::OpenRouter
        | TtsBackend::Cartesia
        | TtsBackend::Deepgram
        | TtsBackend::ElevenLabs
        | TtsBackend::Fish
        | TtsBackend::Speechmatics
        | TtsBackend::Gemini => {
            let display = fono_core::provider_catalog::find(canonical)
                .map_or_else(|| canonical.to_string(), |p| p.display_name.to_string());
            let has_key = secrets.has_in_file(fono_core::providers::tts_key_env(b));
            if has_key {
                display
            } else {
                // Grey-out marker: the tray's submenu builder strips
                // this prefix and sets `enabled: false` on the item.
                format!("{}{display} (no API key)", fono_tray::DISABLED_SENTINEL)
            }
        }
    }
}

/// Render the tray submenu label for an LLM backend (cleanup or
/// assistant — both roles share [`fono_core::config::LlmBackend`]).
///
/// The three non-cloud rows say what they actually are rather than
/// echoing the config token: `local` names the GGUF it will load and
/// `network` names the host it will call, so the menu answers "where
/// does my text go?" at a glance instead of showing an opaque word.
/// Cloud rows use the catalogue display name and are greyed-out via
/// [`fono_tray::DISABLED_SENTINEL`] when their API key is missing.
fn llm_menu_label(
    b: fono_core::config::LlmBackend,
    net: &fono_core::config::LlmNetwork,
    local_model: &str,
    secrets: &fono_core::Secrets,
) -> String {
    use fono_core::config::LlmBackend;
    let canonical = fono_core::providers::llm_backend_str(&b);
    match b {
        LlmBackend::None => "Off (disabled)".to_string(),
        LlmBackend::Local => {
            if local_model.is_empty() {
                "On this computer".to_string()
            } else {
                format!("On this computer ({local_model})")
            }
        }
        LlmBackend::Network => network_host(&net.url).map_or_else(
            || format!("{}My own server (no address set)", fono_tray::DISABLED_SENTINEL),
            |host| format!("My own server ({host})"),
        ),
        _ => {
            let display = fono_core::provider_catalog::find(canonical)
                .map_or_else(|| canonical.to_string(), |p| p.display_name.to_string());
            if secrets.has_in_file(fono_core::providers::llm_key_env(&b)) {
                display
            } else {
                format!("{}{display} (no API key)", fono_tray::DISABLED_SENTINEL)
            }
        }
    }
}

/// `host[:port]` from a configured network URL, for compact tray labels.
/// Falls back to the trimmed URL when it has no recognisable authority,
/// and to `None` when nothing is configured at all.
fn network_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or(after_scheme);
    Some(if authority.is_empty() { trimmed.to_string() } else { authority.to_string() })
}

fn local_wyoming_fullname(config: &Config) -> Option<String> {
    if !config.server.wyoming.enabled {
        return None;
    }
    let instance = if config.network.instance_name.is_empty() {
        format!("fono-{}", hostname()?)
    } else {
        config.network.instance_name.clone()
    };
    Some(format!("{instance}.{}", fono_net::discovery::WYOMING_SERVICE_TYPE))
}

fn discovered_wyoming_peers_for_tray(
    registry: Option<&fono_net::discovery::Registry>,
    local_fullname: Option<&str>,
) -> Vec<fono_net::discovery::DiscoveredPeer> {
    registry
        .map(|registry| {
            registry
                .snapshot()
                .into_iter()
                .filter(|peer| peer.kind == fono_net::discovery::PeerKind::Wyoming)
                .filter(|peer| local_fullname != Some(peer.fullname.as_str()))
                .collect()
        })
        .unwrap_or_default()
}

async fn switch_discovered_stt_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    registry: Option<&fono_net::discovery::Registry>,
    local_fullname: Option<&str>,
    idx: u8,
) {
    let peers = discovered_wyoming_peers_for_tray(registry, local_fullname);
    let Some(peer) = peers.get(idx as usize).cloned() else {
        warn!("tray UseDiscoveredStt({idx}): out of range (max={})", peers.len());
        return;
    };
    let label = peer.tray_label();
    let uri = remote_wyoming_uri(&peer);
    let config_path = paths.config_file();
    let model = peer.model.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        let mut wyoming = cfg.stt.wyoming.unwrap_or_default();
        wyoming.uri = uri;
        if let Some(model) = model {
            wyoming.model = model;
        }
        cfg.stt.wyoming = Some(wyoming);
        cfg.stt.backend = fono_core::config::SttBackend::Wyoming;
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => {
            info!("tray: switched STT to discovered {label}");
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: discovered STT reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — STT reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
        }
        Ok(Err(e)) => {
            warn!("tray: discovered STT switch failed: {e:#}");
            fono_core::notify::send(
                "Fono — STT switch failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: discovered STT switch task join error: {e}"),
    }
}

/// Switch the active polish backend from the tray submenu and trigger a
/// hot-reload of the orchestrator. Same code path as `fono use polish …`.
async fn switch_llm_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    backends: &[fono_core::config::LlmBackend],
    idx: u8,
) {
    let Some(backend) = backends.get(idx as usize) else {
        warn!("tray UsePolish({idx}): out of range (max={})", backends.len());
        return;
    };
    let label = fono_core::providers::llm_backend_str(backend);
    let config_path = paths.config_file();
    let backend_clone = *backend;
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        crate::cli::set_active_llm(&mut cfg, backend_clone);
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            info!("tray: switched LLM to {label}");
            if matches!(backend, fono_core::config::LlmBackend::Local)
                && !ensure_local_polish_with_notify(paths).await
            {
                return;
            }
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: LLM reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — LLM reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
            // Success toast removed: user just clicked the tray menu;
            // the tray label updates to reflect the change.
        }
        Ok(Err(e)) => {
            warn!("tray: LLM switch failed: {e:#}");
            fono_core::notify::send(
                "Fono — LLM switch failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: LLM switch task join error: {e}"),
    }
}

/// Switch the assistant chat backend from the tray's "Assistant
/// backend" submenu. Persists into `[assistant]` and triggers a
/// hot-reload so the change is live without a daemon restart.
async fn switch_assistant_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    backends: &[fono_core::config::LlmBackend],
    idx: u8,
) {
    let Some(backend) = backends.get(idx as usize) else {
        warn!("tray UseAssistant({idx}): out of range (max={})", backends.len());
        return;
    };
    let label = fono_core::providers::llm_backend_str(backend);
    let config_path = paths.config_file();
    let backend_clone = *backend;
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        crate::cli::set_active_assistant(&mut cfg, backend_clone);
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            info!("tray: switched assistant to {label}");
            // Auto-download the embedded local GGUF before reloading, mirroring
            // the STT/polish/TTS switch paths; skips silently for cloud/network
            // backends. Without this, switching to the local assistant would
            // reload straight into a "model not found" error.
            if matches!(backend, fono_core::config::LlmBackend::Local)
                && !ensure_local_assistant_with_notify(paths).await
            {
                return;
            }
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: assistant reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — assistant reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
        }
        Ok(Err(e)) => {
            warn!("tray: assistant switch failed: {e:#}");
            fono_core::notify::send(
                "Fono — assistant switch failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: assistant switch task join error: {e}"),
    }
}

/// Switch the TTS backend from the tray's "TTS backend" submenu.
/// For Wyoming, the existing `[tts.wyoming].uri` is preserved if set
/// (or the default wyoming-piper URI is filled in); for OpenAI /
/// Piper / None the sub-block is cleared so the factory picks up the
/// canonical env-var or a stub error.
async fn switch_tts_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    backends: &[fono_core::config::TtsBackend],
    idx: u8,
) {
    let Some(backend) = backends.get(idx as usize) else {
        warn!("tray UseTts({idx}): out of range (max={})", backends.len());
        return;
    };
    let label = fono_core::providers::tts_backend_str(backend);
    let config_path = paths.config_file();
    let backend_clone = backend.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        crate::cli::set_active_tts(&mut cfg, backend_clone, None);
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            info!("tray: switched TTS to {label}");
            // Switching to the on-device backend with voices not yet
            // downloaded (e.g. the user started on a cloud backend, so
            // startup never fetched them) would reload onto a router
            // that can't load its voice and silently drop every reply.
            // Fetch first, notifying, and only reload once it's ready.
            #[cfg(feature = "tts-local")]
            if matches!(backend, fono_core::config::TtsBackend::Local)
                && !ensure_local_tts_with_notify(paths).await
            {
                return;
            }
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: TTS reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — TTS reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
        }
        Ok(Err(e)) => {
            warn!("tray: TTS switch failed: {e:#}");
            fono_core::notify::send(
                "Fono — TTS switch failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: TTS switch task join error: {e}"),
    }
}

/// Switch the active input device from the tray "Microphone" submenu.
/// On Pulse/PipeWire hosts this calls `pactl set-default-source` so
/// the change applies system-wide and is reflected in pavucontrol /
/// GNOME / KDE settings; on cpal hosts the submenu is hidden so this
/// path is never taken. No config write — Fono no longer keeps an
/// `[audio].input_device` override.
async fn switch_input_device_via_tray(
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    idx: u8,
) {
    let devices = crate::mic_meter::switchable_inputs();
    let Some(dev) = devices.get(idx as usize) else {
        warn!("tray SetInputDevice({idx}): out of range (max={})", devices.len());
        return;
    };
    if let Err(e) = use_input_device(orch, dev).await {
        warn!("tray: microphone switch failed: {e:#}");
        fono_core::notify::send(
            "Fono — microphone switch failed",
            &format!("{e}"),
            "dialog-error",
            5_000,
            fono_core::notify::Urgency::Critical,
        );
    }
}

/// Make `dev` the system's microphone, which is the one Fono records from.
async fn use_input_device(
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    dev: &fono_audio::devices::InputDevice,
) -> Result<()> {
    let fono_audio::devices::InputBackend::Pulse { pa_name } = &dev.backend else {
        anyhow::bail!("choose the microphone in the system's sound settings");
    };
    fono_audio::pulse::set_default_pulse_source(pa_name)?;
    info!("switched the default microphone to {} ({pa_name})", dev.display_name);
    if let Some(o) = orch {
        o.reload().await.context("reload after the microphone switch")?;
    }
    Ok(())
}

/// Make the saved "Start Fono on login" preference and the session's
/// actual autostart registration agree, once, at daemon start.
///
/// A preference that is on with no registration anywhere gets
/// registered: the flag was saved by a version that never acted on it.
/// When a registration exists, it wins and the flag follows it, so an
/// entry written by `fono install`, or one the user switched off in
/// their desktop's own settings, is shown as it is and left alone.
fn reconcile_login_autostart(config_path: &std::path::Path) {
    if !config_path.exists() {
        return;
    }
    let Ok(mut cfg) = fono_core::Config::load(config_path) else { return };
    let wanted = cfg.general.startup_autostart;
    match crate::install::login_autostart() {
        None if wanted => {
            if let Err(e) = crate::install::set_login_autostart(true) {
                warn!("start on login: could not register with the session: {e:#}");
            }
        }
        Some(actual) if actual != wanted => {
            cfg.general.startup_autostart = actual;
            if let Err(e) = cfg.save(config_path) {
                warn!("start on login: could not save the preference: {e:#}");
            }
        }
        _ => {}
    }
}

/// Take a snapshot of the on-disk config fields backing the tray's
/// "Preferences" submenu. Returns a default snapshot on read failure
/// rather than propagating: the tray prefers stale-but-renderable to
/// no-menu, and a missing config file just means first-run defaults.
fn preferences_snapshot_from_disk(
    config_path: &std::path::Path,
    registry: Option<&fono_net::discovery::Registry>,
) -> fono_tray::PreferencesSnapshot {
    let cfg = fono_core::Config::load(config_path).unwrap_or_default();
    let waveform_style = waveform_style_to_idx(cfg.overlay.style);
    let choices = speak_on_choices(cfg.tts.speak_on.as_ref(), registry);
    let speak_on = cfg
        .tts
        .speak_on
        .as_ref()
        .and_then(|chosen| choices.iter().position(|(s, _)| same_network_speaker(s, chosen)))
        .map_or(0, |i| u8::try_from(i + 1).unwrap_or(0));
    fono_tray::PreferencesSnapshot {
        speak_on_choices: choices.into_iter().map(|(_, label)| label).collect(),
        speak_on,
        speak_on_volume: cfg.tts.speak_on_volume.unwrap_or(0),
        auto_mute_system: cfg.general.auto_mute_system,
        also_copy_to_clipboard: cfg.general.also_copy_to_clipboard,
        startup_autostart: cfg.general.startup_autostart,
        // Tray exposes VAD as a boolean. `"energy"` is the only enabled
        // backend today; any non-`"off"` value counts as "on".
        vad_enabled: !cfg.audio.vad_backend.eq_ignore_ascii_case("off"),
        wakeword_enabled: cfg.wakeword.enabled,
        wake_phrases: cfg
            .wakeword
            .phrases
            .iter()
            .map(|p| {
                let action = match p.target {
                    fono_core::config::WakeTarget::Dictation => "Dictation",
                    fono_core::config::WakeTarget::Assistant => "Assistant",
                };
                format!("\u{201c}{}\u{201d} \u{2192} {action}", prettify_wake_phrase(&p.model))
            })
            .collect(),
        auto_stop_silence_ms: cfg.audio.auto_stop_silence_ms,
        waveform_style,
        languages: cfg.general.languages.clone(),
    }
}

/// Whether two config entries name the same device: by id when both have
/// one, else by name.
fn same_network_speaker(
    a: &fono_core::config::NetworkSpeaker,
    b: &fono_core::config::NetworkSpeaker,
) -> bool {
    if a.id.is_empty() || b.id.is_empty() {
        a.name == b.name
    } else {
        a.id == b.id
    }
}

/// The network speakers the "Speak on" menu offers, each with its menu
/// label, sorted by name: every Cast device and UPnP renderer found on the
/// LAN, every ESPHome device found that Fono has an API key for, plus the
/// chosen speaker when it is not found right now (so the menu still shows
/// what is selected).
fn speak_on_choices(
    chosen: Option<&fono_core::config::NetworkSpeaker>,
    registry: Option<&fono_net::discovery::Registry>,
) -> Vec<(fono_core::config::NetworkSpeaker, String)> {
    use fono_core::config::{NetworkSpeaker, NetworkSpeakerKind};
    let peers = registry.map(fono_net::discovery::Registry::snapshot).unwrap_or_default();
    // Read the secrets file only when there is an ESPHome device to look up.
    let esphome_keys = peers
        .iter()
        .any(|peer| peer.kind == fono_net::discovery::PeerKind::Esphome)
        .then(|| fono_core::Paths::resolve().ok())
        .flatten()
        .and_then(|paths| fono_core::Secrets::load(&paths.secrets_file()).ok());
    let mut out: Vec<(NetworkSpeaker, String)> = peers
        .into_iter()
        .filter_map(|peer| {
            let (kind, address) = match peer.kind {
                fono_net::discovery::PeerKind::Cast => (
                    NetworkSpeakerKind::Cast,
                    std::net::SocketAddr::new(peer.address?, peer.port).to_string(),
                ),
                fono_net::discovery::PeerKind::Upnp => (NetworkSpeakerKind::Upnp, peer.path?),
                // An ESPHome device can be a light switch as well as a
                // speaker, and does not say which. The ones Fono has an
                // API key for are the ones the user added as speakers.
                fono_net::discovery::PeerKind::Esphome
                    if esphome_keys.as_ref().is_some_and(|keys| {
                        keys.resolve(&NetworkSpeaker::esphome_key_name(&peer.name)).is_some()
                    }) =>
                {
                    (
                        NetworkSpeakerKind::Esphome,
                        std::net::SocketAddr::new(peer.address?, peer.port).to_string(),
                    )
                }
                _ => return None,
            };
            let speaker = NetworkSpeaker {
                kind,
                name: peer.name.clone(),
                id: peer.device_id.unwrap_or_default(),
                address,
                members: Vec::new(),
            };
            Some((speaker, peer.name))
        })
        .collect();
    if let Some(chosen) = chosen {
        if !out.iter().any(|(s, _)| same_network_speaker(s, chosen)) {
            out.push((chosen.clone(), format!("{} (not found)", chosen.name)));
        }
    }
    // By name. A hand-written insertion sort: the list is a handful of
    // entries, and the standard sort would add a copy of itself to the
    // binary for this element type.
    for i in 1..out.len() {
        let mut j = i;
        while j > 0 && out[j - 1].1.to_lowercase() > out[j].1.to_lowercase() {
            out.swap(j - 1, j);
            j -= 1;
        }
    }
    out
}

/// Apply a "Speak on" choice from the tray: `0` is this computer, `n` the
/// n-th network speaker. Then say a short line there, so the user hears
/// where Fono now speaks.
async fn set_speak_on_via_tray(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    registry: Option<&fono_net::discovery::Registry>,
    idx: u8,
) {
    let config_path = paths.config_file();
    let chosen = fono_core::Config::load(&config_path).ok().and_then(|cfg| cfg.tts.speak_on);
    let speaker = if let Some(i) = idx.checked_sub(1) {
        let Some((speaker, _)) =
            speak_on_choices(chosen.as_ref(), registry).into_iter().nth(i.into())
        else {
            warn!("tray SetSpeakOn({idx}): out of range");
            return;
        };
        Some(speaker)
    } else {
        None
    };
    let speaker = match (speaker, registry) {
        (Some(mut speaker), Some(registry)) => {
            if let Some(members) = cast_group_members(&speaker, registry).await {
                speaker.members = members;
            }
            Some(speaker)
        }
        (speaker, _) => speaker,
    };
    let place = speaker.as_ref().map_or_else(|| "this computer".to_string(), |s| s.name.clone());
    apply_pref_via_tray(paths, orch, "speaker", move |cfg| cfg.tts.speak_on = speaker).await;

    let paths = paths.clone();
    tokio::spawn(async move {
        let Ok(cfg) = fono_core::Config::load(&paths.config_file()) else { return };
        if matches!(cfg.tts.backend, fono_core::config::TtsBackend::None) {
            return;
        }
        let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
        let line = format!("Fono now speaks on {place}.");
        // No daemon sockets: this is the daemon, and `cfg` is fresh.
        if let Err(e) =
            fono_mcp_server::voice_io::speak_text(&cfg, &secrets, &line, None, &[]).await
        {
            warn!("speaker check on {place} failed: {e:#}");
        }
    });
}

/// The `host:port` of each member of a Cast speaker group, asked from the
/// group itself and matched to the devices found on the LAN. Empty for a
/// single device. `None` when the group does not answer, so the caller keeps
/// what it has.
async fn cast_group_members(
    speaker: &fono_core::config::NetworkSpeaker,
    registry: &fono_net::discovery::Registry,
) -> Option<Vec<String>> {
    // A Cast device listens on 8009; a group gets a port of its own on one
    // of its members.
    let cast = speaker.kind == fono_core::config::NetworkSpeakerKind::Cast;
    if !cast || speaker.address.ends_with(":8009") {
        return Some(Vec::new());
    }
    let reported = match fono_net::cast::group_members(speaker.address.parse().ok()?).await {
        Ok(reported) => reported,
        Err(e) => {
            debug!("speaker group {}: cannot list its members: {e:#}", speaker.name);
            return None;
        }
    };
    let found = speak_on_choices(None, Some(registry));
    let mut members = Vec::new();
    for (id, name) in reported {
        if let Some((device, _)) = found.iter().find(|(device, _)| device.id == id) {
            members.push(device.address.clone());
        } else {
            debug!("speaker group {}: member {name} is not on the network", speaker.name);
        }
    }
    if members.is_empty() {
        // mDNS has not found the members yet (just started); ask again later.
        return None;
    }
    members.sort();
    Some(members)
}

/// Keep `[tts.speak_on]` pointing at the chosen device. A Cast device keeps
/// its id when DHCP moves it, so when the id shows up at another address the
/// config follows it. For a speaker group, the member list follows what the
/// group reports.
async fn follow_network_speaker(
    paths: fono_core::Paths,
    orch: Option<Arc<crate::session::SessionOrchestrator>>,
    registry: fono_net::discovery::Registry,
) {
    /// Ask a group for its members again every this many ticks (5 minutes).
    const MEMBERS_EVERY: u32 = 10;
    // The first look waits for mDNS to have found the devices.
    let first = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut tick = tokio::time::interval_at(first, std::time::Duration::from_secs(30));
    let mut ticks = 0u32;
    loop {
        tick.tick().await;
        ticks = ticks.wrapping_add(1);
        let Ok(cfg) = fono_core::Config::load(&paths.config_file()) else { continue };
        let Some(chosen) = cfg.tts.speak_on else { continue };
        let mut wanted = chosen.clone();
        if !chosen.id.is_empty() {
            let found = speak_on_choices(None, Some(&registry));
            if let Some((found, _)) = found.into_iter().find(|(s, _)| s.id == chosen.id) {
                wanted.address = found.address;
            }
        }
        if wanted.members.is_empty() || ticks.is_multiple_of(MEMBERS_EVERY) {
            if let Some(members) = cast_group_members(&wanted, &registry).await {
                wanted.members = members;
            }
        }
        if wanted == chosen {
            continue;
        }
        info!("speaker {} is now at {} {:?}", wanted.name, wanted.address, wanted.members);
        apply_pref_via_tray(&paths, orch.as_ref(), "speaker address", move |cfg| {
            // Leave it alone if the user chose another speaker meanwhile.
            if cfg.tts.speak_on.as_ref().is_some_and(|now| same_network_speaker(now, &wanted)) {
                cfg.tts.speak_on = Some(wanted);
            }
        })
        .await;
    }
}

/// Prettify a wake-phrase model id for display, e.g. `"hey_jarvis"` →
/// `"Hey Jarvis"`. Splits on underscores and title-cases each word.
fn prettify_wake_phrase(model: &str) -> String {
    model
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + chars.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Map a `WaveformStyle` to its index in `fono_tray::WAVEFORM_STYLES`.
fn waveform_style_to_idx(style: fono_core::config::WaveformStyle) -> u8 {
    match style {
        fono_core::config::WaveformStyle::Bars => 0,
        fono_core::config::WaveformStyle::Oscilloscope => 1,
        fono_core::config::WaveformStyle::Fft => 2,
        fono_core::config::WaveformStyle::Heatmap => 3,
        fono_core::config::WaveformStyle::Transcript => 4,
        fono_core::config::WaveformStyle::Terrain3d => 5,
        fono_core::config::WaveformStyle::System360 => 6,
        fono_core::config::WaveformStyle::Cortex => 7,
    }
}

/// Inverse of `waveform_style_to_idx`. Returns `None` on out-of-range
/// indices so the caller can surface a `warn!` instead of silently
/// reverting to Bars.
fn waveform_style_from_idx(idx: u8) -> Option<fono_core::config::WaveformStyle> {
    match idx {
        0 => Some(fono_core::config::WaveformStyle::Bars),
        1 => Some(fono_core::config::WaveformStyle::Oscilloscope),
        2 => Some(fono_core::config::WaveformStyle::Fft),
        3 => Some(fono_core::config::WaveformStyle::Heatmap),
        4 => Some(fono_core::config::WaveformStyle::Transcript),
        5 => Some(fono_core::config::WaveformStyle::Terrain3d),
        6 => Some(fono_core::config::WaveformStyle::System360),
        7 => Some(fono_core::config::WaveformStyle::Cortex),
        _ => None,
    }
}

/// Map a tray `ToggleLanguage(idx)` index to the BCP-47 code in
/// `LANGUAGE_SHORTLIST`. Returns `None` on out-of-range so the
/// caller can `warn!` instead of silently no-oping.
fn language_code_from_idx(idx: u8) -> Option<&'static str> {
    fono_tray::LANGUAGE_SHORTLIST.get(idx as usize).map(|(code, _)| *code)
}

/// Add Fono to newly found coding agents and tell the user once which.
fn announce_new_agents(paths: &fono_core::Paths) {
    let agents = match crate::agent_connect::connect_new_agents(paths) {
        Ok(agents) if !agents.is_empty() => agents,
        Ok(_) => return,
        Err(e) => return warn!("connecting coding agents failed: {e:#}"),
    };
    info!(agents = ?agents, "added Fono to coding agents");
    let list = match agents.as_slice() {
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => return,
    };
    let cfg = fono_core::Config::load(&paths.config_file()).unwrap_or_default();
    let first = crate::agent_jobs::configured(&cfg, paths).into_iter().next();
    let body = first.map_or_else(
        || {
            "New sessions get a short spoken summary; questions stay on screen. Change this per \
             agent in the tray under Coding agents."
                .to_owned()
        },
        |a| {
            format!(
                "New sessions get a short spoken summary; questions stay on screen. The assistant \
                 can also hand them work: \"ask {} to …\". Change either per agent in the tray \
                 under Coding agents.",
                a.label
            )
        },
    );
    fono_core::notify::send(
        &format!("Fono is now available in {list}"),
        &body,
        "audio-input-microphone",
        10_000,
        fono_core::notify::Urgency::Normal,
    );
}

/// Shared load → mutate → save → reload path for tray Preferences
/// toggles. Mirrors the structure of `switch_stt_via_tray` /
/// `switch_llm_via_tray` but parametrised on a closure so each new
/// preference doesn't need its own ~30-line helper. The closure
/// receives `&mut Config` and mutates one field; we re-load fresh
/// from disk inside the spawn_blocking task to avoid clobbering any
/// concurrent `fono use ...` write.
///
/// The closure is boxed here so the body below exists once in the binary,
/// not once per preference.
fn apply_pref_via_tray<'a, F>(
    paths: &'a fono_core::Paths,
    orch: Option<&'a Arc<crate::session::SessionOrchestrator>>,
    field: &'static str,
    mutate: F,
) -> impl std::future::Future<Output = ()> + Send + 'a
where
    F: FnOnce(&mut fono_core::Config) + Send + 'static,
{
    apply_pref(paths, orch, field, Box::new(mutate))
}

async fn apply_pref(
    paths: &fono_core::Paths,
    orch: Option<&Arc<crate::session::SessionOrchestrator>>,
    field: &'static str,
    mutate: Box<dyn FnOnce(&mut fono_core::Config) + Send>,
) {
    let config_path = paths.config_file();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut cfg = fono_core::Config::load(&config_path)?;
        mutate(&mut cfg);
        cfg.save(&config_path)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            info!("tray: updated {field}");
            if let Some(o) = orch {
                if let Err(e) = o.reload().await {
                    warn!("tray: {field} reload failed: {e:#}");
                    fono_core::notify::send(
                        "Fono — settings reload failed",
                        &format!("{e}"),
                        "dialog-error",
                        5_000,
                        fono_core::notify::Urgency::Critical,
                    );
                }
            }
        }
        Ok(Err(e)) => {
            warn!("tray: {field} update failed: {e:#}");
            fono_core::notify::send(
                "Fono — settings update failed",
                &format!("{e}"),
                "dialog-error",
                5_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => warn!("tray: {field} update task join error: {e}"),
    }
}

/// Spawn `fono settings` in the user's preferred terminal. Picked in
/// order: `$TERMINAL` (honoured by the tray "Open settings (TUI)…"
/// entry), then a small list of common Linux terminals. Falls back to
/// `xdg-open` on the daemon's own argv0 with a `settings` arg, which
/// most desktops will resolve via the `.desktop` file. The daemon
/// does NOT block on the spawned process — the terminal lives until
/// the user closes it.
fn open_settings_tui() {
    use std::process::Command;
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("fono"));
    let exe_str = exe.to_string_lossy().into_owned();
    let env_term = std::env::var("TERMINAL").ok();
    let candidates: Vec<&str> = env_term
        .as_deref()
        .into_iter()
        .chain([
            "xdg-terminal-exec",
            "kgx",
            "konsole",
            "alacritty",
            "kitty",
            "wezterm",
            "foot",
            "xfce4-terminal",
            "gnome-terminal",
            "xterm",
        ])
        .collect();
    for term in candidates {
        // Most terminals accept `-e <cmd> [args...]`; konsole prefers `-e`
        // with a single string. We pass argv-style and let the shell
        // re-quote — `fono` itself doesn't take spaces in argv0.
        let spawn = match term {
            "konsole" => Command::new(term).args(["-e", &exe_str, "settings"]).spawn(),
            // gnome-terminal needs `--` to terminate its option parser
            // before forwarding.
            "gnome-terminal" => Command::new(term).args(["--", &exe_str, "settings"]).spawn(),
            _ => Command::new(term).args(["-e", &exe_str, "settings"]).spawn(),
        };
        if spawn.is_ok() {
            info!("tray: launched settings TUI in {term}");
            return;
        }
    }
    warn!(
        "tray: could not launch a terminal for `fono settings` — \
         set $TERMINAL or run `fono settings` manually"
    );
}

/// Ensure the local STT (whisper) model referenced by the on-disk
/// config is present, surfacing user-visible notifications around any
/// download. Returns `true` when the model is ready to load (either
/// already present or successfully downloaded), `false` on failure —
/// callers must NOT proceed to reload the orchestrator on `false`.
async fn ensure_local_stt_with_notify(paths: &fono_core::Paths) -> bool {
    let cfg = match fono_core::Config::load(&paths.config_file()) {
        Ok(c) => c,
        Err(e) => {
            warn!("ensure_local_stt: config load failed: {e:#}");
            return false;
        }
    };
    let model = cfg.stt.local.model.clone();
    let quantization = cfg.stt.local.quantization.clone();
    let size_hint = crate::models::local_stt_size_mb(&model, &quantization);
    let resolved_path = crate::models::resolve_local_stt(&model, &quantization)
        .ok()
        .flatten()
        .map(|(info, q)| crate::models::whisper_dest(paths, info.name, q));
    let dest_exists = resolved_path.as_ref().is_some_and(|p| p.exists());
    if !dest_exists {
        let body = size_hint.map_or_else(
            || format!("Whisper model: {model}"),
            |mb| format!("Whisper model: {model} ({mb} MB)"),
        );
        fono_core::notify::send(
            "Fono — downloading speech model",
            &body,
            "emblem-downloads",
            4_000,
            fono_core::notify::Urgency::Normal,
        );
    }
    match crate::models::ensure_local_stt(paths, &model, &quantization).await {
        Ok(crate::models::EnsureOutcome::Downloaded) => {
            fono_core::notify::send(
                "Fono — speech model ready",
                &format!("{model} downloaded and cached"),
                "emblem-default",
                4_000,
                fono_core::notify::Urgency::Normal,
            );
            true
        }
        Ok(_) => true,
        Err(e) => {
            warn!("ensure_local_stt: download failed: {e:#}");
            fono_core::notify::send(
                "Fono — speech model download failed",
                &format!("{e}"),
                "dialog-error",
                6_000,
                fono_core::notify::Urgency::Critical,
            );
            false
        }
    }
}

/// LLM counterpart to [`ensure_local_stt_with_notify`]. Same contract:
/// returns `true` when the GGUF is ready to load, `false` on failure.
async fn ensure_local_polish_with_notify(paths: &fono_core::Paths) -> bool {
    let cfg = match fono_core::Config::load(&paths.config_file()) {
        Ok(c) => c,
        Err(e) => {
            warn!("ensure_local_polish: config load failed: {e:#}");
            return false;
        }
    };
    let model = cfg.polish.local.model.clone();
    let size_hint = crate::models::local_llm_size_mb(&model);
    // Canonicalize to the stem the downloader writes so the "already present"
    // check (and thus the download toast) matches a repo-style config name.
    let stem = fono_polish::LocalLlmRegistry::resolve_filename_stem(&model);
    let dest_exists = paths.polish_models_dir().join(format!("{stem}.gguf")).exists();
    if !dest_exists {
        let body = size_hint.map_or_else(
            || format!("LLM model: {model}"),
            |mb| format!("LLM model: {model} ({mb} MB)"),
        );
        fono_core::notify::send(
            "Fono — downloading cleanup model",
            &body,
            "emblem-downloads",
            4_000,
            fono_core::notify::Urgency::Normal,
        );
    }
    match crate::models::ensure_local_llm(paths, &model).await {
        Ok(crate::models::EnsureOutcome::Downloaded) => {
            fono_core::notify::send(
                "Fono — cleanup model ready",
                &format!("{model} downloaded and cached"),
                "emblem-default",
                4_000,
                fono_core::notify::Urgency::Normal,
            );
            true
        }
        Ok(_) => true,
        Err(e) => {
            warn!("ensure_local_polish: download failed: {e:#}");
            fono_core::notify::send(
                "Fono — cleanup model download failed",
                &format!("{e}"),
                "dialog-error",
                6_000,
                fono_core::notify::Urgency::Critical,
            );
            false
        }
    }
}

/// Assistant counterpart to [`ensure_local_polish_with_notify`]. When the
/// on-disk config's `[assistant]` resolves to the embedded local model (the
/// `ollama` backend with no manual server endpoint), ensure its GGUF is
/// downloaded — with the same download/ready/failure notifications — before a
/// live switch triggers a reload. Returns `true` when the assistant is ready
/// to load, which includes the no-op cases (cloud backend, manual local
/// server, or assistant disabled) where there is nothing to fetch. This is the
/// assistant-side analogue of the STT/polish/TTS ensure steps; without it a
/// tray switch to the local assistant would reload straight into a "model not
/// found" error instead of auto-downloading.
async fn ensure_local_assistant_with_notify(paths: &fono_core::Paths) -> bool {
    let cfg = match fono_core::Config::load(&paths.config_file()) {
        Ok(c) => c,
        Err(e) => {
            warn!("ensure_local_assistant: config load failed: {e:#}");
            return false;
        }
    };
    if !cfg.assistant.enabled || !fono_assistant::uses_embedded_local_model(&cfg.assistant) {
        // Cloud backend, manual local server, or disabled — no GGUF to fetch.
        return true;
    }
    let model = cfg.assistant.local.model.clone();
    let size_hint = crate::models::local_llm_size_mb(&model);
    // Canonicalize to the stem the downloader writes so the "already present"
    // check matches a repo-style config name (e.g. a copied `…-GGUF`).
    let stem = fono_polish::LocalLlmRegistry::resolve_filename_stem(&model);
    let dest_exists = paths.polish_models_dir().join(format!("{stem}.gguf")).exists();
    if !dest_exists {
        let body = size_hint.map_or_else(
            || format!("Assistant model: {model}"),
            |mb| format!("Assistant model: {model} ({mb} MB)"),
        );
        fono_core::notify::send(
            "Fono — downloading assistant model",
            &body,
            "emblem-downloads",
            4_000,
            fono_core::notify::Urgency::Normal,
        );
    }
    match crate::models::ensure_local_llm(paths, &model).await {
        Ok(crate::models::EnsureOutcome::Downloaded) => {
            fono_core::notify::send(
                "Fono — assistant model ready",
                &format!("{model} downloaded and cached"),
                "emblem-default",
                4_000,
                fono_core::notify::Urgency::Normal,
            );
            true
        }
        Ok(_) => true,
        Err(e) => {
            warn!("ensure_local_assistant: download failed: {e:#}");
            fono_core::notify::send(
                "Fono — assistant model download failed",
                &format!("{e}"),
                "dialog-error",
                6_000,
                fono_core::notify::Urgency::Critical,
            );
            false
        }
    }
}

/// Local TTS counterpart to [`ensure_local_stt_with_notify`]. Ensures
/// the on-device Piper voice(s) the on-disk config requires are present,
/// downloading and notifying around any fetch. Returns `true` when the
/// voices are ready to load, `false` on failure — callers must NOT
/// reload the orchestrator on `false` (the local router would fail to
/// load and replies would be silent). Only compiled with `tts-local`;
/// without it, switching to Local surfaces a "not compiled in" error
/// from the factory on reload, so no ensure step is needed.
#[cfg(feature = "tts-local")]
async fn ensure_local_tts_with_notify(paths: &fono_core::Paths) -> bool {
    let cfg = match fono_core::Config::load(&paths.config_file()) {
        Ok(c) => c,
        Err(e) => {
            warn!("ensure_local_tts: config load failed: {e:#}");
            return false;
        }
    };
    if let Some(mb) = crate::models::local_tts_pending_mb(paths, &cfg) {
        fono_core::notify::send(
            "Fono — downloading voice",
            &format!("On-device TTS voice ({mb} MB)"),
            "emblem-downloads",
            4_000,
            fono_core::notify::Urgency::Normal,
        );
    }
    match crate::models::ensure_local_tts(paths, &cfg).await {
        Ok(crate::models::EnsureOutcome::Downloaded) => {
            fono_core::notify::send(
                "Fono — voice ready",
                "On-device TTS voice downloaded and cached",
                "emblem-default",
                4_000,
                fono_core::notify::Urgency::Normal,
            );
            true
        }
        Ok(_) => true,
        Err(e) => {
            warn!("ensure_local_tts: download failed: {e:#}");
            fono_core::notify::send(
                "Fono — voice download failed",
                &format!("{e}"),
                "dialog-error",
                6_000,
                fono_core::notify::Urgency::Critical,
            );
            false
        }
    }
}

/// Render the tray "Update to vX.Y.Z" label from the shared update
/// status; returns `None` when no upgrade is available so the menu
/// falls back to its on-demand "Check for updates…" copy.
#[allow(clippy::significant_drop_tightening)]
fn update_label(status: &Arc<RwLock<Option<fono_update::UpdateStatus>>>) -> Option<String> {
    let g = status.read().ok()?;
    let info = g.as_ref()?.available()?;
    // Suppress the generic "Update to vX" entry when the only thing
    // changing is the build variant (CPU↔GPU at the same version).
    // The dedicated `gpu_upgrade_label` provider already surfaces a
    // user-friendly "Update for GPU acceleration" entry in that case;
    // showing both would just duplicate the action.
    if info.is_variant_switch_only(env!("CARGO_PKG_VERSION")) {
        return None;
    }
    Some(format!("Update to {}", info.tag))
}

/// Tray-driven update flow. Two modes depending on `update_status`:
///
/// * If a check has already classified an update as `Available`, jump
///   straight to download + apply, then re-exec the daemon into the new
///   binary so the user immediately runs the new version.
/// * If the cache is empty or up-to-date, run an on-demand check and
///   surface the result via a desktop notification (clicking the menu
///   entry without a pending update behaves like `fono update --check`).
async fn apply_update_via_tray(update_status: Arc<RwLock<Option<fono_update::UpdateStatus>>>) {
    let cached = update_status.read().ok().and_then(|g| g.clone());
    let info_opt = cached.as_ref().and_then(fono_update::UpdateStatus::available).cloned();
    let info = if let Some(i) = info_opt {
        i
    } else {
        // No pending update — run an on-demand check and notify.
        let st = fono_update::check(
            env!("CARGO_PKG_VERSION"),
            crate::variant::VARIANT.release_asset_prefix(),
            fono_update::Channel::Stable,
        )
        .await;
        if let Ok(mut g) = update_status.write() {
            *g = Some(st.clone());
        }
        match st {
            fono_update::UpdateStatus::UpToDate { current } => {
                fono_core::notify::send(
                    "Fono — up to date",
                    &format!("Running v{current}; no newer release available."),
                    "emblem-default",
                    4_000,
                    fono_core::notify::Urgency::Low,
                );
                return;
            }
            fono_update::UpdateStatus::CheckFailed { error, .. } => {
                warn!("tray update check failed: {error}");
                fono_core::notify::send(
                    "Fono — update check failed",
                    &error,
                    "dialog-error",
                    5_000,
                    fono_core::notify::Urgency::Critical,
                );
                return;
            }
            fono_update::UpdateStatus::Available { info, .. } => info,
        }
    };

    fono_core::notify::send(
        "Fono — downloading update",
        &format!("Fetching {} ({} MB)…", info.asset_name, info.asset_size / 1_048_576),
        "emblem-downloads",
        4_000,
        fono_core::notify::Urgency::Normal,
    );

    match fono_update::apply_update(&info, fono_update::ApplyOpts::default()).await {
        Ok(out) => {
            info!(
                "tray: installed update at {} ({} bytes, sha={})",
                out.installed_at.display(),
                out.bytes,
                out.sha256
            );
            // macOS: re-seal the app bundle with the same local
            // identity so the TCC Accessibility grant survives the
            // swap. No-op elsewhere and for bare-binary installs.
            match crate::install::resign_after_update(&out.installed_at, Some(&info.version)) {
                Some(true) => info!("tray: re-signed Fono.app (stable identity, grants preserved)"),
                Some(false) => {
                    warn!("tray: re-signed Fono.app ad-hoc; Accessibility may need re-granting");
                }
                None => {}
            }
            fono_core::notify::send(
                "Fono — update installed",
                &format!("Restarting into {} …", info.tag),
                "emblem-default",
                3_000,
                fono_core::notify::Urgency::Normal,
            );
            // Give the notification daemon a beat to render before we
            // replace the process image.
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            // `restart_in_place`'s Ok variant is `Infallible`, so on
            // success it never returns; we only land here when execv
            // failed to replace the process image. Pass `out.installed_at`
            // explicitly: `current_exe()` resolves to the pre-rename
            // inode (now at `<target>.bak`) and exec'ing that re-runs
            // the OLD binary, so the update silently fails to take
            // effect — the user has to manually restart for the new
            // binary to load.
            let Err(e) = fono_update::restart_in_place(&out.installed_at);
            warn!("tray: re-exec failed: {e:#}");
            fono_core::notify::send(
                "Fono — restart failed",
                &format!("Update installed; please restart Fono manually.\n{e}"),
                "dialog-warning",
                8_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        Err(e) => {
            warn!("tray: apply_update failed: {e:#}");
            fono_core::notify::send(
                "Fono — update failed",
                &format!("{e}"),
                "dialog-error",
                8_000,
                fono_core::notify::Urgency::Critical,
            );
        }
    }
}

/// Shared, hot-reloadable handles for the LAN Wyoming server and its
/// mDNS advertiser. Cloned into the tray-action task so the "Wyoming
/// server" toggle can start/stop the listener in place — no daemon
/// restart. Held by the daemon for its lifetime; dropping the last
/// clone closes the listener and fires the mDNS goodbye.
#[derive(Clone)]
struct WyomingControl {
    rt: Arc<tokio::sync::Mutex<WyomingRuntime>>,
    /// The shared mDNS service daemon, when discovery came up. Needed
    /// to register/unregister the Wyoming advert on toggle.
    mdns: Option<mdns_sd::ServiceDaemon>,
    /// The discovery registry, so the local peer can be (un)seeded as
    /// the listener starts/stops.
    registry: Option<fono_net::discovery::Registry>,
}

/// The live handles owned by a [`WyomingControl`]. Both are `None` when
/// the listener is stopped.
#[derive(Default)]
struct WyomingRuntime {
    server: Option<fono_net::wyoming::server::WyomingServerHandle>,
    advert: Option<fono_net::discovery::advertiser::AdvertiserHandle>,
}

impl WyomingControl {
    /// Whether the LAN listener is currently running.
    async fn is_running(&self) -> bool {
        self.rt.lock().await.server.is_some()
    }

    /// Reconcile the running listener (and its mDNS advert) with
    /// `config.server.wyoming.enabled`, starting or stopping both in
    /// place. Idempotent: a no-op when already in the desired state.
    async fn reconcile(
        &self,
        config: &Config,
        paths: &Paths,
        orch: Option<&Arc<SessionOrchestrator>>,
    ) {
        let mut rt = self.rt.lock().await;
        let want = config.server.wyoming.enabled;
        let running = rt.server.is_some();
        if want && !running {
            let handle = spawn_wyoming_server_if_enabled(config, paths, orch).await;
            let started = handle.is_some();
            rt.server = handle;
            if started {
                if let Some(daemon) = &self.mdns {
                    if let Some((h, host)) = spawn_wyoming_advert(daemon, config) {
                        if let Some(reg) = &self.registry {
                            reg.upsert(local_wyoming_peer(config, &host, h.fullname()));
                        }
                        rt.advert = Some(h);
                    }
                }
            }
        } else if !want && running {
            // Dropping both handles shuts the listener and fires the
            // mDNS goodbye; in-flight connections finish naturally.
            rt.server = None;
            rt.advert = None;
        }
    }
}

/// Hot-reloadable control for the local LLM inference server (OpenAI +
/// Ollama HTTP API; ADR 0036). Mirrors [`WyomingControl`]: owns the live
/// listener + mDNS advert handles behind a mutex so the tray toggle can
/// start/stop the server in place without a daemon restart.
#[derive(Clone)]
struct LlmControl {
    rt: Arc<tokio::sync::Mutex<LlmRuntime>>,
    /// The shared mDNS service daemon, when discovery came up. Needed to
    /// register/unregister the `_ollama._tcp` advert on toggle.
    mdns: Option<mdns_sd::ServiceDaemon>,
    /// The discovery registry, so the local peer can be (un)seeded as the
    /// listener starts/stops.
    registry: Option<fono_net::discovery::Registry>,
    /// Filesystem paths, needed to build the per-request audio hooks
    /// (`/v1/audio/speech`, `/v1/audio/transcriptions`) which re-read
    /// config + secrets fresh on each call.
    paths: Paths,
}

/// The live handles owned by an [`LlmControl`]. Both are `None` when the
/// listener is stopped.
#[derive(Default)]
struct LlmRuntime {
    server: Option<fono_net::LlmServerHandle>,
    advert: Option<fono_net::discovery::advertiser::AdvertiserHandle>,
}

impl LlmControl {
    /// Whether the LLM listener is currently running.
    async fn is_running(&self) -> bool {
        self.rt.lock().await.server.is_some()
    }

    /// Reconcile the running listener (and its mDNS advert) with
    /// `config.server.llm.enabled`, starting or stopping both in place.
    /// Idempotent: a no-op when already in the desired state.
    async fn reconcile(&self, config: &Config, orch: Option<&Arc<SessionOrchestrator>>) {
        let mut rt = self.rt.lock().await;
        let want = config.server.llm.enabled;
        let running = rt.server.is_some();
        if want && !running {
            let handle = spawn_llm_server_if_enabled(config, orch, &self.paths).await;
            let started = handle.is_some();
            rt.server = handle;
            if started {
                if let Some(daemon) = &self.mdns {
                    if let Some((h, host)) = spawn_llm_advert(daemon, config) {
                        if let Some(reg) = &self.registry {
                            reg.upsert(local_llm_peer(config, &host, h.fullname()));
                        }
                        rt.advert = Some(h);
                    }
                }
            }
        } else if !want && running {
            // Dropping both handles shuts the listener and fires the
            // mDNS goodbye; in-flight connections finish naturally.
            rt.server = None;
            rt.advert = None;
        }
    }
}

/// Handle a tray `ToggleWyomingServer` action: flip
/// `[server.wyoming].enabled`, persist, hot-reload the listener in place,
/// and notify. Factored out (and `Box::pin`-ned at the call site) to keep
/// the tray-dispatch async block's stack frame under clippy's
/// `large_stack_frames` threshold. The one switch serves STT always and
/// TTS automatically whenever a `[tts]` backend is configured.
async fn toggle_wyoming_server_via_tray(
    paths: &Paths,
    wyoming_ctl: &WyomingControl,
    orch: Option<&Arc<SessionOrchestrator>>,
) {
    match fono_core::Config::load(&paths.config_file()) {
        Ok(mut cfg) => {
            cfg.server.wyoming.enabled = !cfg.server.wyoming.enabled;
            let new_state = cfg.server.wyoming.enabled;
            if let Err(e) = cfg.save(&paths.config_file()) {
                warn!("tray ToggleWyomingServer: save failed: {e:#}");
                return;
            }
            wyoming_ctl.reconcile(&cfg, paths, orch).await;
            let running = wyoming_ctl.is_running().await;
            info!(enabled = new_state, running, "Wyoming server toggled via tray (hot-reloaded)");
            let body = if new_state && running {
                "Wyoming server is live on the LAN — sharing speech-to-text, plus \
                 text-to-speech when a voice backend is configured."
            } else if new_state {
                "Wyoming server enabled, but the listener could not start — check the logs \
                 (no STT backend, or the port is busy)."
            } else {
                "Wyoming server stopped — Fono is no longer shared on the LAN."
            };
            fono_core::notify::send(
                "Fono — Wyoming server",
                body,
                "network-server",
                6_000,
                fono_core::notify::Urgency::Normal,
            );
        }
        Err(e) => warn!("tray ToggleWyomingServer: load config failed: {e:#}"),
    }
}

/// Handle a tray `ToggleLlmServer` action: flip `[server.llm].enabled`,
/// persist, hot-reload the listener in place, and notify. Factored out of
/// the tray-dispatch closure to keep that async block's stack frame under
/// clippy's `large_stack_frames` threshold (the closure already handles
/// every other tray action inline).
async fn toggle_llm_server_via_tray(
    paths: &Paths,
    llm_ctl: &LlmControl,
    orch: Option<&Arc<SessionOrchestrator>>,
) {
    match fono_core::Config::load(&paths.config_file()) {
        Ok(mut cfg) => {
            cfg.server.llm.enabled = !cfg.server.llm.enabled;
            let new_state = cfg.server.llm.enabled;
            if let Err(e) = cfg.save(&paths.config_file()) {
                warn!("tray ToggleLlmServer: save failed: {e:#}");
                return;
            }
            llm_ctl.reconcile(&cfg, orch).await;
            let running = llm_ctl.is_running().await;
            info!(enabled = new_state, running, "LLM server toggled via tray (hot-reloaded)");
            let body = if new_state && running {
                "Local LLM server is live on the LAN — sharing a text assistant model \
                 over the OpenAI and Ollama APIs."
            } else if new_state && orch.is_some_and(|o| o.assistant_is_realtime_only()) {
                "LLM server enabled, but the assistant is a realtime (speech-to-speech) \
                 model and the same-provider text fallback couldn't start — add the \
                 provider API key with `fono keys add`, or set [server.llm].model."
            } else if new_state {
                "LLM server enabled, but the listener could not start — check the logs (no \
                 [assistant] backend configured, or the port is busy)."
            } else {
                "LLM server stopped — Fono is no longer shared on the LAN."
            };
            fono_core::notify::send(
                "Fono — LLM server",
                body,
                "network-server",
                6_000,
                fono_core::notify::Urgency::Normal,
            );
        }
        Err(e) => warn!("tray ToggleLlmServer: load config failed: {e:#}"),
    }
}

/// Voices advertised in `info.tts[].voices`, derived from the active
/// `[tts]` backend. Local (on-device) backends advertise the whole
/// embedded catalog so Home Assistant can pick any installed voice at
/// no cost. Cloud backends advertise *none*: every `synthesize` request
/// then synthesises with the daemon's single configured `[tts].voice`,
/// so a LAN peer can't run up cloud bills by voice-shopping (option B
/// of the design discussion).
fn wyoming_tts_voices(config: &Config) -> Vec<fono_net::wyoming::server::AdvertisedVoice> {
    #[cfg(feature = "tts-local")]
    use fono_core::config::TtsBackend;
    match config.tts.backend {
        #[cfg(feature = "tts-local")]
        TtsBackend::Local => fono_tts::voices::catalog()
            .unwrap_or_default()
            .into_iter()
            .map(|v| fono_net::wyoming::server::AdvertisedVoice {
                name: v.name,
                languages: vec![v.language],
                description: None,
                version: None,
            })
            .collect(),
        // A cloud voice: the provider's catalogued voices, with the
        // configured one first. Without at least one voice Home Assistant
        // does not offer text-to-speech at all.
        _ => {
            let id = fono_core::providers::tts_backend_str(&config.tts.backend);
            let palette = fono_core::provider_catalog::tts_palette(id);
            let mut names: Vec<String> =
                palette.voices().iter().map(|v| v.backend_id.clone()).collect();
            let chosen = config.tts.voice.trim();
            if !chosen.is_empty() && !names.iter().any(|n| n == chosen) {
                names.insert(0, chosen.to_string());
            }
            names
                .into_iter()
                .map(|name| fono_net::wyoming::server::AdvertisedVoice {
                    name,
                    languages: config.general.languages.clone(),
                    description: None,
                    version: None,
                })
                .collect()
        }
    }
}

/// Wake-word models advertised in `info.wake[].models`, derived from the
/// active `[wakeword].phrases`. Falls back to the default "hey fono"
/// model when the feature is enabled but no explicit phrases are listed,
/// so the wake service always advertises at least one model. The spoken
/// `phrase` is a best-effort readable form of the model id.
fn wyoming_wake_models(config: &Config) -> Vec<fono_net::wyoming::server::AdvertisedWakeModel> {
    // Mirror exactly what the detector will run (crate::wake::effective_wake
    // _phrases): the configured phrases, or the runtime default model when
    // none are configured. Keeps the advertised `info.wake` list in lockstep
    // with the bound detector.
    crate::wake::effective_wake_phrases(&config.wakeword)
        .into_iter()
        .map(|p| {
            let model = p.model;
            let phrase = model.replace('_', " ");
            fono_net::wyoming::server::AdvertisedWakeModel {
                name: model,
                languages: config.general.languages.clone(),
                phrase: Some(phrase),
                description: Some("fono local wake-word detector".to_string()),
                version: None,
            }
        })
        .collect()
}

/// Resolve `[server.wyoming].auth_token_ref` through secrets.toml first, then
/// the environment, like every other `*_ref` field. A bare env lookup made a
/// token saved with `fono keys` invisible here. Warns when the server is
/// reachable from the network with no token.
fn resolve_wyoming_token(
    paths: &Paths,
    token_ref: &str,
    bind: &str,
    loopback_only: bool,
) -> Option<String> {
    let token = if token_ref.is_empty() {
        None
    } else {
        let token = Secrets::load(&paths.secrets_file()).unwrap_or_default().resolve(token_ref);
        if token.is_none() {
            warn!(
                "[server.wyoming].auth_token_ref = {token_ref:?} is not in secrets.toml or the \
                 environment; the Wyoming server will run without a token"
            );
        }
        token
    };
    if !loopback_only && token.is_none() {
        warn!(
            "[server.wyoming] is bound beyond loopback ({bind}) with no token — anyone on the \
             network can use this machine for speech-to-text and text-to-speech. Set \
             [server.wyoming].auth_token_ref."
        );
    }
    token
}

/// Spawn the LAN Wyoming server if `[server.wyoming].enabled = true`
/// and the orchestrator is alive. Returns `None` when the server is
/// disabled, the orchestrator is in degraded mode, or the listener
/// fails to bind (failures are logged at `warn!` and never abort the
/// daemon — dictation must keep working even if the LAN server can't
/// come up).
async fn spawn_wyoming_server_if_enabled(
    config: &Config,
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> Option<fono_net::wyoming::server::WyomingServerHandle> {
    let cfg = &config.server.wyoming;
    if !cfg.enabled {
        return None;
    }
    let Some(orch) = orchestrator else {
        warn!(
            "[server.wyoming].enabled = true but the daemon is in degraded mode \
             (no STT backend); skipping Wyoming server"
        );
        return None;
    };

    let loopback_only = cfg.bind == "127.0.0.1" || cfg.bind == "::1";
    let auth_token = resolve_wyoming_token(paths, &cfg.auth_token_ref, &cfg.bind, loopback_only);
    let model = config.stt.local.model.clone();
    // TTS rides this same listener and is served automatically whenever
    // a `[tts]` backend is configured (the orchestrator hands out a
    // snapshot only then). Advertised voices are derived from that
    // backend; see `wyoming_tts_voices`.
    let serve_tts =
        cfg.serves(fono_core::config::WyomingService::Tts) && orch.tts_snapshot().is_some();
    let tts_voices = if serve_tts { wyoming_tts_voices(config) } else { Vec::new() };
    let advertised_voice_count = tts_voices.len();
    // Wake-word SERVER direction: expose Fono's local detector over the
    // Wyoming `Detection` protocol automatically, exactly like STT (always)
    // and TTS (whenever a backend is configured). Capability is a build-time
    // fact — a fetchable default model always exists — so any binary that can
    // do wake serves it the moment the Wyoming server is up, independent of
    // the local always-on listener (`[wakeword].enabled`). Audio stays on the
    // machine: the server *is* the detector. The privacy-breaking CLIENT
    // direction (`[wakeword].wyoming` with a uri) is unrelated and never
    // advertises a wake service here.
    let serve_wake =
        cfg.serves(fono_core::config::WyomingService::Wake) && crate::wake::detection_available();
    let wake_models = if serve_wake { wyoming_wake_models(config) } else { Vec::new() };
    // Conversation agent: offered only when an assistant is set up.
    let handle_advert = if cfg.serves(fono_core::config::WyomingService::Handle) {
        crate::wyoming_handle::advertised(config, orch)
    } else {
        None
    };
    let serve_handle = handle_advert.is_some();
    let server_cfg = fono_net::wyoming::server::WyomingServerConfig {
        bind: cfg.bind.clone(),
        port: cfg.port,
        auth_token,
        server_name: "Fono".to_string(),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        models: vec![fono_net::wyoming::server::AdvertisedModel {
            name: model,
            languages: config.general.languages.clone(),
            description: Some(format!(
                "fono daemon backend: {}",
                fono_core::providers::stt_backend_str(&config.stt.backend)
            )),
            version: None,
        }],
        loopback_only,
        tts_voices,
        wake_models,
        // Local speech-to-text on a CPU that cannot run it would only
        // answer every request with an error, so it is not offered.
        serve_asr: cfg.serves(fono_core::config::WyomingService::Asr)
            && !(config.stt.backend == fono_core::config::SttBackend::Local
                && fono_core::hwcheck::local_models_unsupported().is_some()),
        handle: handle_advert,
    };

    let orch_for_provider = Arc::clone(orch);
    let provider: fono_net::wyoming::server::SttProvider =
        Arc::new(move || orch_for_provider.stt_snapshot());
    let mut server = fono_net::wyoming::server::WyomingServer::new(server_cfg, provider);
    if serve_tts {
        if let Some(initial) = orch.tts_snapshot() {
            let orch_tts = Arc::clone(orch);
            let tts_provider: fono_net::wyoming::server::TtsProvider =
                Arc::new(move || orch_tts.tts_snapshot().unwrap_or_else(|| Arc::clone(&initial)));
            server = server.with_tts(tts_provider);
            info!(
                "Wyoming server: TTS serving enabled ({advertised_voice_count} advertised \
                 voice(s))"
            );
        }
    } else if cfg.serves(fono_core::config::WyomingService::Tts) {
        info!("Wyoming server: no [tts] backend configured; not serving text-to-speech");
    }
    if serve_wake {
        server = bind_wyoming_wake(server, config, paths);
    }
    if serve_handle {
        server =
            server.with_handle(crate::wyoming_handle::provider(Arc::clone(orch), paths.clone()));
        info!("Wyoming server: conversation agent enabled (Fono assistant)");
    }
    match server.start().await {
        Ok(handle) => {
            info!(
                "Wyoming server listening on {} (loopback_only={})",
                handle.local_addr(),
                loopback_only
            );
            Some(handle)
        }
        Err(e) => {
            warn!("Wyoming server failed to start: {e:#}");
            None
        }
    }
}

/// Bind Fono's own wake-word detector to the Wyoming server, fetching the
/// served models first if they are missing.
fn bind_wyoming_wake(
    mut server: fono_net::wyoming::server::WyomingServer,
    config: &Config,
    paths: &Paths,
) -> fono_net::wyoming::server::WyomingServer {
    // Bind a wake provider that builds the *same* detector as the local
    // listener, per connection, so the LAN wake service runs on-device.
    // fono-net's `WakeProvider` is invoked once per accepted
    // connection (wake sessions are stateful).
    // Build from the *effective* config so a fresh install with no
    // `[wakeword].phrases` still serves the runtime default model.
    let wake_cfg = crate::wake::effective_wake_config(&config.wakeword);
    let wake_paths = paths.clone();
    // Ensure the served models' `.ort` files are cached even when the
    // local always-on listener is disabled (it owns the other fetch
    // path). Per-connection detectors built before the fetch completes
    // fall back to the stub and recover on the next connection.
    for phrase in &wake_cfg.phrases {
        let id = phrase.model.clone();
        let cache_dir = wake_paths.cache_dir.clone();
        let r = fono_audio::wake_registry::model_paths(&id, &cache_dir);
        if !(r.melspec.exists() && r.embedding.exists() && r.classifier.exists()) {
            tokio::spawn(async move {
                match fono_audio::wake_registry::fetch_model(&id, &cache_dir, None).await {
                    Ok(_) => info!("Wyoming server: fetched wake model '{id}'"),
                    Err(e) => warn!("Wyoming server: wake model '{id}' fetch failed: {e:#}"),
                }
            });
        }
    }
    let wake_provider: fono_net::wyoming::server::WakeProvider =
        Arc::new(move || crate::wake::build_detector(&wake_cfg, &wake_paths));
    server = server.with_wake(wake_provider);
    info!("Wyoming server: wake-word detection service enabled (audio stays local)");
    server
}

/// The model id surfaced by the LLM server's `/v1/models` + `/api/tags`.
/// Cosmetic: the server drives whichever assistant the orchestrator
/// hands out regardless of the `model` field a client sends. Accounts
/// for the `[server.llm].model` override and the realtime→text-sibling
/// fallback (ADR 0036) — so a Gemini Live primary advertises the
/// `gemini-flash-lite-latest` text model it actually serves — falling
/// back to `"fono"` when nothing resolves.
fn llm_model_name(config: &Config) -> String {
    let m = config.server.llm.model.trim();
    let override_model = (!m.is_empty()).then_some(m);
    let name = fono_assistant::server_assistant_model_name(&config.assistant, override_model);
    if name.is_empty() {
        "fono".to_string()
    } else {
        name
    }
}

/// What the served model is, in the terms an Ollama client asks for: how big it
/// is, which model it is, and how much it will read at once.
///
/// Only a local model can answer the first two, since only it has files to
/// measure; a cloud or self-hosted backend leaves them blank and the server
/// falls back to identifying it by name.
fn llm_model_facts(config: &Config, paths: &Paths) -> fono_net::ModelFacts {
    let m = config.server.llm.model.trim();
    let file = fono_assistant::served_local_model_file(
        &config.assistant,
        (!m.is_empty()).then_some(m),
        &paths.polish_models_dir(),
    );
    fono_net::ModelFacts {
        size_bytes: file
            .as_deref()
            .and_then(fono_core::prompt_cache::model_files_size)
            .unwrap_or_default(),
        digest: file.as_deref().and_then(fono_core::prompt_cache::model_digest).unwrap_or_default(),
        // Only a local model's context is Fono's to state. A served cloud model
        // has one, but it is the provider's number and we would be guessing.
        context_length: if file.is_some() { config.assistant.local.context } else { 0 },
    }
}

/// Spawn the local LLM inference server if `[server.llm].enabled = true`
/// and an assistant backend is configured. Returns `None` when the
/// server is disabled, no assistant is available, or the listener fails
/// to bind (failures are logged at `warn!` and never abort the daemon —
/// dictation must keep working even if the LLM server can't come up).
/// Mirrors [`spawn_wyoming_server_if_enabled`]. See ADR 0036.
async fn spawn_llm_server_if_enabled(
    config: &Config,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    paths: &Paths,
) -> Option<fono_net::LlmServerHandle> {
    let cfg = &config.server.llm;
    if !cfg.enabled {
        return None;
    }
    let Some(orch) = orchestrator else {
        warn!(
            "[server.llm].enabled = true but the daemon is in degraded mode \
             (no STT backend); skipping LLM server"
        );
        return None;
    };
    if orch.server_assistant_snapshot().is_none() {
        if orch.assistant_is_realtime_only() {
            warn!(
                "[server.llm].enabled = true and the active [assistant] is a realtime \
                 speech-to-speech model (e.g. Gemini Live), but the same-provider text \
                 fallback could not be built — most likely a missing API key. Add the \
                 provider key with `fono keys add`, or set [server.llm].model to a staged \
                 text model; skipping LLM server"
            );
        } else {
            warn!(
                "[server.llm].enabled = true but no [assistant] backend is configured; \
                 skipping LLM server (set [assistant].backend)"
            );
        }
        return None;
    }

    let loopback_only = cfg.bind == "127.0.0.1" || cfg.bind == "::1";
    // Inbound API-key auth (replaces the single static token). Loopback is
    // always trusted; non-loopback callers need a valid key when `auth`.
    let auth = match crate::api_key_auth::ApiKeyAuth::open(paths) {
        Ok(a) => a,
        Err(e) => {
            warn!("LLM server: cannot open API-key store: {e:#}; skipping LLM server");
            return None;
        }
    };
    // One-time migration of any legacy [server.llm].auth_token_ref into a key.
    crate::api_key_auth::migrate_legacy_token(
        &auth,
        "llm",
        &cfg.auth_token_ref,
        Secrets::load(&paths.secrets_file()).unwrap_or_default().resolve(&cfg.auth_token_ref),
    );
    if !loopback_only && cfg.auth && auth.active_count() == 0 {
        warn!(
            "[server.llm] is bound beyond loopback ({}) with auth on but no API keys exist — \
             all remote requests will be rejected. Create one with `fono server keys create`.",
            cfg.bind
        );
    }
    if !loopback_only && !cfg.auth {
        warn!(
            "[server.llm] is bound beyond loopback ({}) with auth DISABLED — anyone on the \
             network can drive your assistant (and any paid cloud key it proxies). Set \
             [server.llm].auth = true.",
            cfg.bind
        );
    }
    let server_cfg = fono_net::LlmServerConfig {
        bind: cfg.bind.clone(),
        port: cfg.port,
        auth_enabled: cfg.auth,
        model_name: llm_model_name(config),
        model_facts: llm_model_facts(config, paths),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        loopback_only,
    };

    // Provider closure invoked per request so `Reload`-driven assistant
    // backend swaps are tracked without restarting the listener.
    let orch_for_provider = Arc::clone(orch);
    let provider: fono_net::AssistantProvider =
        Arc::new(move || orch_for_provider.server_assistant_snapshot());
    // Cloud pass-through upstream (ADR 0036): when the served backend is
    // an OpenAI-compatible cloud provider the OpenAI surface forwards
    // requests verbatim for full tool/vision/parameter fidelity. `None`
    // for non-proxyable backends, where the assistant adapter drives.
    let orch_for_upstream = Arc::clone(orch);
    let upstream: fono_net::UpstreamProvider =
        Arc::new(move || orch_for_upstream.server_upstream_snapshot());
    let model = server_cfg.model_name.clone();
    // OpenAI-compatible audio surface (`/v1/audio/speech`,
    // `/v1/audio/transcriptions`). Same per-request hooks the settings
    // server mounts, so routing/synthesis logic is shared and config /
    // secrets changes take effect without restarting the listener.
    let speech = speech_hook(paths.config_file(), paths.secrets_file(), paths.voices_dir());
    let transcribe =
        transcribe_hook(paths.config_file(), paths.secrets_file(), paths.whisper_models_dir());
    match fono_net::LlmServer::new(server_cfg, provider)
        .with_upstream(upstream)
        .with_audio(Some(speech), Some(transcribe))
        .with_auth(auth.verifier(), auth.usage_sink())
        .start()
        .await
    {
        Ok(handle) => {
            info!(
                "LLM server listening on {} (model={model}, loopback_only={loopback_only}); \
                 OpenAI + Ollama API + audio (speech/transcriptions)",
                handle.local_addr()
            );
            Some(handle)
        }
        Err(e) => {
            warn!("LLM server failed to start: {e:#}");
            None
        }
    }
}

/// Shared slot holding the (lazily started) web settings server handle.
/// The tray's "Settings…" entry starts the listener on demand.
type WebSettingsSlot = Arc<tokio::sync::Mutex<Option<fono_net::WebSettingsHandle>>>;

/// Spawn the web settings UI server if `[server.web].enabled = true`.
/// Returns `None` when disabled or when the listener fails to bind
/// (failures are logged at `warn!` and never abort the daemon).
/// Mirrors [`spawn_llm_server_if_enabled`].
///
/// The hook closures re-read config/secrets from disk on every request
/// (disk is the source of truth, same as the tray preference paths) and
/// route saves through `Config::save` → `SessionOrchestrator::reload` →
/// `WakeHandle::reload`, so a browser save behaves exactly like
/// `fono use …` + `fono reload`.
async fn spawn_web_settings_if_enabled(
    config: &Config,
    paths: &Paths,
    secrets: &Secrets,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
    llm_ctl: &LlmControl,
    wyoming_ctl: &WyomingControl,
) -> Option<fono_net::WebSettingsHandle> {
    if !config.server.web.enabled {
        return None;
    }
    spawn_web_settings(config, paths, secrets, orchestrator, wake, llm_ctl, wyoming_ctl).await
}

/// Tray "Settings…" handler: lazy-start the web settings listener when
/// it isn't running (persisting `server.web.enabled = true` so it
/// survives restarts), then open the page in the default browser.
///
/// `fragment` picks the page's view (`""` for settings, `"#/welcome"` for
/// the first-run welcome screen).
async fn open_settings_web_via_tray(
    paths: &Paths,
    slot: &WebSettingsSlot,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
    llm_ctl: &LlmControl,
    wyoming_ctl: &WyomingControl,
    fragment: &str,
) {
    let mut guard = slot.lock().await;
    if guard.is_none() {
        let cfg = match Config::load(&paths.config_file()) {
            Ok(mut cfg) => {
                if !cfg.server.web.enabled {
                    cfg.server.web.enabled = true;
                    if let Err(e) = cfg.save(&paths.config_file()) {
                        warn!("tray OpenSettingsWeb: save failed: {e:#}");
                    }
                }
                cfg
            }
            Err(e) => {
                warn!("tray OpenSettingsWeb: load config failed: {e:#}");
                return;
            }
        };
        let secrets = Secrets::load(&paths.secrets_file()).unwrap_or_default();
        *guard =
            spawn_web_settings(&cfg, paths, &secrets, orchestrator, wake, llm_ctl, wyoming_ctl)
                .await;
    }
    if let Some(handle) = guard.as_ref() {
        open_url(&format!("{}{fragment}", web_settings_url(&handle.local_addr())));
    } else {
        fono_core::notify::send(
            "Fono — settings page failed to start",
            "The web settings listener could not start. Check the log \
             (`fono doctor -f`) and `[server.web]` in config.toml.",
            "dialog-error",
            8_000,
            fono_core::notify::Urgency::Critical,
        );
    }
}

/// How long further presses of the assistant key leave the settings page
/// they opened alone, so impatient presses don't pile up tabs.
const SETUP_REOPEN_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Browser URL for a web-settings listener address. Unspecified binds
/// (`0.0.0.0` / `::`) aren't browsable — substitute loopback.
fn web_settings_url(addr: &std::net::SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        format!("http://127.0.0.1:{}/", addr.port())
    } else {
        format!("http://{addr}/")
    }
}

/// The `[server.web].trusted_proxy` address, or `None` when it is empty
/// or not an IP address (a bad value trusts nobody, with a warning).
fn trusted_proxy(value: &str) -> Option<std::net::IpAddr> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let ip = value.parse().ok();
    if ip.is_none() {
        warn!("[server.web].trusted_proxy {value:?} is not an IP address; trusting no proxy");
    }
    ip
}

/// Start the web settings server unconditionally (caller has already
/// decided it should run).
async fn spawn_web_settings(
    config: &Config,
    paths: &Paths,
    secrets: &Secrets,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
    llm_ctl: &LlmControl,
    wyoming_ctl: &WyomingControl,
) -> Option<fono_net::WebSettingsHandle> {
    let cfg = &config.server.web;
    let loopback_only = cfg.bind == "127.0.0.1" || cfg.bind == "::1";
    let auth = match crate::api_key_auth::ApiKeyAuth::open(paths) {
        Ok(a) => a,
        Err(e) => {
            warn!("web settings: cannot open API-key store: {e:#}; not starting settings UI");
            return None;
        }
    };
    crate::api_key_auth::migrate_legacy_token(
        &auth,
        "web",
        &cfg.auth_token_ref,
        secrets.resolve(&cfg.auth_token_ref),
    );
    if !loopback_only && cfg.auth && auth.active_count() == 0 {
        warn!(
            "[server.web] is bound beyond loopback ({}) with auth on but no API keys exist — \
             remote access will be rejected. Create one locally, then share it.",
            cfg.bind
        );
    }
    if !loopback_only && !cfg.auth {
        warn!(
            "[server.web] is bound beyond loopback ({}) with auth DISABLED — anyone on the \
             network can rewrite the config; set [server.web].auth = true",
            cfg.bind
        );
    }
    let server_cfg = fono_net::WebSettingsConfig {
        bind: cfg.bind.clone(),
        port: cfg.port,
        auth_enabled: cfg.auth,
        loopback_only,
        trusted_proxy: trusted_proxy(&cfg.trusted_proxy),
    };
    let hooks = web_settings_hooks(paths, orchestrator, wake, &auth, llm_ctl, wyoming_ctl);
    match fono_net::WebSettingsServer::new(server_cfg, hooks)
        .with_auth(auth.verifier(), auth.usage_sink())
        .start()
        .await
    {
        Ok(handle) => {
            info!(
                "web settings UI listening on http://{} (loopback_only={loopback_only})",
                handle.local_addr()
            );
            Some(handle)
        }
        Err(e) => {
            warn!("web settings server failed to start: {e:#}");
            None
        }
    }
}

/// Run the doctor checks off the async runtime. A process-wide mutex
/// deduplicates concurrent runs (web UI + IPC): the probes spawn
/// subprocesses (Vulkan probe, `wpctl`/`pactl`) and there is no value in
/// running two full reports at once — the second caller simply waits for
/// its own fresh run right after the first finishes. This is
/// deduplication, not caching: every call produces a fresh report.
async fn run_doctor(
    paths: Paths,
    orchestrator: Option<Arc<SessionOrchestrator>>,
) -> Result<crate::doctor::DoctorReport> {
    static GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _running = GUARD.lock().await;
    // Kick off the live API-key reachability probes first so they run
    // concurrently with the synchronous `gather` pass (hardware, model,
    // config checks). `gather` blocks for the probe results only when it
    // reaches the provider matrix, by which point the local checks have
    // already absorbed most of the network wait.
    let probe_paths = paths.clone();
    let probe_task =
        tokio::spawn(async move { crate::doctor::probe_configured_keys(&probe_paths).await });
    let handle = tokio::runtime::Handle::current();
    let caches = orchestrator.map(|o| o.prompt_cache_snapshots()).unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        crate::doctor::gather(&paths, &caches, || handle.block_on(probe_task).unwrap_or_default())
    })
    .await
    .context("doctor task panicked")?
}

/// The doctor hook (`GET /api/doctor`): runs the full diagnostic suite and
/// serializes the report. Split out to keep [`web_settings_hooks`] within the
/// line budget.
fn doctor_hook(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> fono_net::web_settings::DoctorFn {
    let doctor_paths = paths.clone();
    let orch = orchestrator.map(Arc::clone);
    Arc::new(move || {
        let paths = doctor_paths.clone();
        let orch = orch.clone();
        Box::pin(async move {
            let report = run_doctor(paths, orch).await.map_err(|e| format!("doctor: {e:#}"))?;
            serde_json::to_value(&report).map_err(|e| format!("serialize doctor report: {e}"))
        })
    })
}

/// The prompt-cache hook (`GET /api/promptcache`): the live shape of every
/// prompt-state cache the loaded backends keep, assistant first.
///
/// Synchronous, unlike the doctor hook — it spawns nothing and contacts
/// nothing, so the page can refresh it between turns of a conversation
/// without the daemon doing any work it wouldn't otherwise do. Answers with
/// an empty list rather than an error when there is no cache to describe
/// (degraded mode, a cloud backend, or a build without embedded llama.cpp),
/// so the panel can say "nothing to show" instead of "broken".
fn prompt_cache_hook(
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> fono_net::web_settings::PromptCacheFn {
    let orch = orchestrator.map(Arc::clone);
    Arc::new(move || {
        let caches = orch.as_ref().map(|o| o.prompt_cache_snapshots()).unwrap_or_default();
        let caches =
            serde_json::to_value(caches).map_err(|e| format!("serialize prompt cache: {e}"))?;
        Ok(serde_json::json!({ "caches": caches }))
    })
}

/// `GET /api/wake/models`: hosted wake models merged with the files on disk.
fn wake_models_hook(paths: &Paths) -> fono_net::web_settings::WakeModelsFn {
    let cache_dir = paths.cache_dir.clone();
    Arc::new(move || {
        let cache_dir = cache_dir.clone();
        Box::pin(async move { crate::wake::models_json(&cache_dir).await })
    })
}

/// Whether [`spawn_model_downloads`] is fetching something.
static MODELS_DOWNLOADING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Download the models the saved config needs and does not have, then load
/// them. A second call while one runs does nothing: the running one looks at
/// the config again before it ends.
fn spawn_model_downloads(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: Option<&crate::wake::WakeHandle>,
) {
    use std::sync::atomic::Ordering;
    if MODELS_DOWNLOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (paths, orch, wake) = (paths.clone(), orchestrator.map(Arc::clone), wake.cloned());
    tokio::spawn(async move {
        // The settings of the last try, and whether it left a model missing.
        let mut last = String::new();
        let mut failed = false;
        while let Ok(config) = Config::load(&paths.config_file()) {
            let settings = serde_json::to_string(&config).unwrap_or_default();
            let missing = crate::models::downloads_pending(&paths, &config);
            failed = missing && settings == last;
            if !missing || failed {
                break;
            }
            if let Err(e) = Box::pin(crate::models::ensure_models(&paths, &config)).await {
                warn!("model download failed: {e:#}");
            }
            last = settings;
        }
        MODELS_DOWNLOADING.store(false, Ordering::SeqCst);
        if failed {
            fono_core::notify::send(
                "Fono — a model could not be downloaded",
                "Check the internet connection and the free disk space, then save the settings \
                 again.",
                "dialog-error",
                8_000,
                fono_core::notify::Urgency::Critical,
            );
        }
        if let Some(orch) = orch {
            match orch.reload().await {
                Ok(summary) => info!("models ready: {summary}"),
                Err(e) => warn!("reload after model download failed: {e:#}"),
            }
        }
        if let Some(wake) = wake {
            wake.reload();
        }
    });
}

/// `/api/mic`: list the microphones, switch between them, read the level.
fn microphone_hook(
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> fono_net::web_settings::MicrophoneFn {
    use fono_net::web_settings::MicrophoneRequest;
    let orch = orchestrator.map(Arc::clone);
    Arc::new(move |request| {
        let orch = orch.clone();
        Box::pin(async move {
            // All of these run a sound-server tool or open the microphone.
            let blocking = |f: fn() -> std::result::Result<serde_json::Value, String>| async move {
                tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())?
            };
            match request {
                MicrophoneRequest::List => blocking(|| Ok(crate::mic_meter::list())).await,
                MicrophoneRequest::Level => blocking(crate::mic_meter::level).await,
                MicrophoneRequest::Use(id) => {
                    let devices = tokio::task::spawn_blocking(crate::mic_meter::switchable_inputs)
                        .await
                        .map_err(|e| e.to_string())?;
                    let is_it = |d: &&fono_audio::devices::InputDevice| {
                        matches!(&d.backend,
                            fono_audio::devices::InputBackend::Pulse { pa_name } if *pa_name == id)
                    };
                    let dev = devices
                        .iter()
                        .find(is_it)
                        .ok_or_else(|| "that microphone is no longer connected".to_string())?;
                    use_input_device(orch.as_ref(), dev).await.map_err(|e| format!("{e:#}"))?;
                    blocking(|| {
                        crate::mic_meter::stop();
                        Ok(crate::mic_meter::list())
                    })
                    .await
                }
            }
        })
    })
}

/// `GET /api/config`: the config as it is on disk.
fn get_config_hook(config_path: std::path::PathBuf) -> fono_net::web_settings::GetConfigFn {
    Arc::new(move || {
        let cfg = Config::load(&config_path).map_err(|e| format!("load config: {e}"))?;
        serde_json::to_value(&cfg).map_err(|e| format!("serialize config: {e}"))
    })
}

/// `PUT /api/config`: save the settings and put them to use.
fn put_config_hook(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
    llm_ctl: &LlmControl,
    wyoming_ctl: &WyomingControl,
) -> fono_net::web_settings::PutConfigFn {
    let cp = paths.config_file();
    let orch = orchestrator.map(Arc::clone);
    let wake_put = wake.clone();
    let put_paths = paths.clone();
    let llm_ctl_put = llm_ctl.clone();
    let wyoming_ctl_put = wyoming_ctl.clone();
    Arc::new(move |value| {
        let cp = cp.clone();
        let orch = orch.clone();
        let wake = wake_put.clone();
        let put_paths = put_paths.clone();
        let llm_ctl = llm_ctl_put.clone();
        let wyoming_ctl = wyoming_ctl_put.clone();
        Box::pin(async move {
            let mut new_cfg: Config =
                serde_json::from_value(value).map_err(|e| format!("invalid config: {e}"))?;
            new_cfg.migrate().map_err(|e| format!("config migration: {e}"))?;
            new_cfg.save(&cp).map_err(|e| format!("save config: {e}"))?;
            info!("web settings: config saved via browser UI");
            // Start/stop the LAN listeners in place so toggling
            // `[server.llm]` / `[server.wyoming]` from the browser takes
            // effect immediately, exactly like the tray toggles do — no
            // daemon restart. (The web server can't reconcile itself from
            // inside its own request handler; that still needs a restart.)
            llm_ctl.reconcile(&new_cfg, orch.as_ref()).await;
            wyoming_ctl.reconcile(&new_cfg, &put_paths, orch.as_ref()).await;
            let downloading = crate::models::downloads_pending(&put_paths, &new_cfg);
            match orch.as_ref() {
                Some(o) => match o.reload().await {
                    Ok(_) => {
                        wake.reload();
                        if downloading {
                            spawn_model_downloads(&put_paths, orch.as_ref(), Some(&wake));
                            return Ok("Saved. The model is downloading now; Fono switches to it \
                                       when it is ready."
                                .to_string());
                        }
                        Ok("Saved".to_string())
                    }
                    Err(e) => {
                        Ok(format!("saved, but hot-reload failed: {e:#} (restart the daemon)"))
                    }
                },
                None => Ok("saved; daemon is in degraded mode (restart to apply)".to_string()),
            }
        })
    })
}

/// Build the daemon-side hook closures for the web settings server:
/// config read/write, write-only secret updates, and page metadata.
/// Split out of [`spawn_web_settings`] to keep both under clippy's
/// `too_many_lines`.
fn web_settings_hooks(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
    auth: &crate::api_key_auth::ApiKeyAuth,
    llm_ctl: &LlmControl,
    wyoming_ctl: &WyomingControl,
) -> fono_net::WebSettingsHooks {
    let config_path = paths.config_file();
    let secrets_path = paths.secrets_file();

    let get_config = get_config_hook(config_path.clone());

    let put_config = put_config_hook(paths, orchestrator, wake, llm_ctl, wyoming_ctl);
    let set_secret = set_secret_hook(secrets_path.clone(), orchestrator, wake);

    let (get_vocabulary, put_vocabulary) = vocabulary_hooks(paths);
    let (list_speakers, rename_speaker, delete_speaker, enroll_speaker, calibrate_speaker) =
        speaker_hooks(paths);
    let list_utterances = list_utterances_hook(paths);
    let delete_utterance = delete_utterance_hook(paths);
    let speak = speech_hook(config_path.clone(), secrets_path.clone(), paths.voices_dir());
    let meta = meta_hook(
        config_path,
        secrets_path,
        paths.polish_models_dir(),
        wyoming_ctl.registry.clone(),
        orchestrator.map(Arc::clone),
    );
    let doctor = doctor_hook(paths, orchestrator);
    let prompt_cache = prompt_cache_hook(orchestrator);
    let (list_tools, set_tool_enabled, discover_tools, edit_shortcut) =
        tool_catalog_hooks(paths, orchestrator);
    let probe_llm = probe_llm_hook(paths);
    let list_voices = list_voices_hook(paths);
    let (list_agents, test_agent, set_speaker_access) = agent_hooks(paths);
    let (list_dictation, list_threads, get_thread, delete_history) = history_hooks(paths);

    fono_net::WebSettingsHooks {
        get_config,
        put_config,
        set_secret,
        get_vocabulary,
        put_vocabulary,
        meta,
        wake_meter: Arc::new(crate::wake::meter::snapshot),
        wake_models: wake_models_hook(paths),
        microphone: microphone_hook(orchestrator),
        doctor,
        prompt_cache,
        speak,
        list_api_keys: auth.list_hook(),
        create_api_key: auth.create_hook(),
        update_api_key: auth.update_hook(),
        delete_api_key: auth.delete_hook(),
        list_speakers,
        rename_speaker,
        set_speaker_access,
        delete_speaker,
        enroll_speaker,
        calibrate_speaker,
        list_utterances,
        delete_utterance,
        list_tools,
        set_tool_enabled,
        discover_tools,
        edit_shortcut,
        probe_llm,
        list_voices,
        list_agents,
        test_agent,
        list_dictation,
        list_threads,
        get_thread,
        delete_history,
        onboarding: crate::welcome::hook(paths, orchestrator, wake),
    }
}

/// `/api/history/*`: let the browser read back what Fono has saved —
/// dictation transcripts and assistant conversations, each carrying the
/// detected speaker when speaker verification made a match.
///
/// Every closure opens its own short-lived connection rather than holding
/// one open. History browsing is an occasional, human-paced activity, and
/// a connection per request keeps this completely out of the way of the
/// dictation pipeline's own handle.
fn history_hooks(
    paths: &Paths,
) -> (
    fono_net::web_settings::ListDictationFn,
    fono_net::web_settings::ListThreadsFn,
    fono_net::web_settings::GetThreadFn,
    fono_net::web_settings::DeleteHistoryFn,
) {
    use fono_core::conversations::ConversationStore;
    use fono_core::history::HistoryDb;

    let hp = paths.history_db();
    let list_dictation: fono_net::web_settings::ListDictationFn = Arc::new(move |query, limit| {
        let db = HistoryDb::open(&hp).map_err(|e| format!("open history: {e}"))?;
        let q = query.trim();
        // FTS5 MATCH would reject bare punctuation and unbalanced quotes
        // that a user can easily type into a search box, so wrap the terms
        // as a quoted phrase and fall back to the recent list on error.
        let entries = if q.is_empty() {
            db.recent(limit).map_err(|e| format!("read history: {e}"))?
        } else {
            let phrase = format!("\"{}\"", q.replace('"', ""));
            db.search(&phrase, limit).unwrap_or_default()
        };
        let entries: Vec<serde_json::Value> = entries.iter().map(dictation_json).collect();
        Ok(serde_json::json!({ "entries": entries }))
    });

    let cp = paths.conversations_db();
    let list_threads: fono_net::web_settings::ListThreadsFn = Arc::new(move |limit| {
        // No file yet means the assistant has not been used (or saving is
        // off) — an empty list, not an error.
        if !cp.exists() {
            return Ok(serde_json::json!({ "threads": [] }));
        }
        let store = ConversationStore::open(&cp).map_err(|e| format!("open conversations: {e}"))?;
        let threads: Vec<serde_json::Value> = store
            .recent_threads(limit)
            .map_err(|e| format!("read conversations: {e}"))?
            .iter()
            .map(thread_json)
            .collect();
        Ok(serde_json::json!({ "threads": threads }))
    });

    let cp = paths.conversations_db();
    let get_thread: fono_net::web_settings::GetThreadFn = Arc::new(move |id| {
        let store = ConversationStore::open(&cp).map_err(|e| format!("open conversations: {e}"))?;
        let turns: Vec<serde_json::Value> = store
            .turns(id)
            .map_err(|e| format!("read conversation: {e}"))?
            .iter()
            .map(turn_json)
            .collect();
        if turns.is_empty() {
            return Err("no such conversation".to_string());
        }
        Ok(serde_json::json!({ "id": id, "turns": turns }))
    });

    let hp = paths.history_db();
    let cp = paths.conversations_db();
    let delete_history: fono_net::web_settings::DeleteHistoryFn = Arc::new(move |kind, id| {
        if kind == "dictation" {
            let db = HistoryDb::open(&hp).map_err(|e| format!("open history: {e}"))?;
            return db.delete(id).map_err(|e| format!("delete history: {e}"));
        }
        delete_conversations(&cp, id)
    });

    (list_dictation, list_threads, get_thread, delete_history)
}

/// One dictation row as the history page wants it.
fn dictation_json(t: &fono_core::history::Transcription) -> serde_json::Value {
    serde_json::json!({
        "id": t.id,
        "ts": t.ts,
        "duration_ms": t.duration_ms,
        "raw": t.raw,
        "cleaned": t.cleaned,
        "app_class": t.app_class,
        "app_title": t.app_title,
        "stt_backend": t.stt_backend,
        "polish_backend": t.polish_backend,
        "language": t.language,
        "speaker": t.speaker,
    })
}

/// One conversation thread, summarised for the list view — enough to
/// render a row without loading its turns.
fn thread_json(s: &fono_core::conversations::ThreadSummary) -> serde_json::Value {
    serde_json::json!({
        "id": s.thread.id,
        "started_at": s.thread.started_at,
        "last_at": s.thread.last_at,
        "ended": s.thread.ended_at.is_some(),
        "turn_count": s.thread.turn_count,
        "backend": s.thread.backend,
        "model": s.thread.model,
        "preview": s.preview,
        "speakers": s.speakers,
    })
}

/// One turn inside an expanded thread.
fn turn_json(t: &fono_core::conversations::Turn) -> serde_json::Value {
    serde_json::json!({
        "ordinal": t.ordinal,
        "role": t.role.as_str(),
        "text": t.text,
        "ts": t.ts,
        "speaker": t.speaker,
        "latency_ms": t.latency_ms,
        "partial": t.partial,
        // Only a tool result carries a verdict, and it is deliberately the
        // stored one: a Home Assistant call that worked comes back saying
        // `"failed": []`, so the text cannot be read for it. `null` means
        // nobody recorded how it went, which the page must not paint as
        // success.
        "ok": t.ok,
    })
}

/// Delete one conversation thread, or every one of them when `id` is
/// `None`. A missing file means there is nothing to delete, not an error.
fn delete_conversations(
    path: &std::path::Path,
    id: Option<i64>,
) -> std::result::Result<usize, String> {
    use fono_core::conversations::ConversationStore;

    if !path.exists() {
        return Ok(0);
    }
    let store = ConversationStore::open(path).map_err(|e| format!("open conversations: {e}"))?;
    id.map_or_else(
        || store.delete_all_threads().map_err(|e| format!("delete conversations: {e}")),
        |id| {
            store
                .delete_thread(id)
                .map(usize::from)
                .map_err(|e| format!("delete conversation: {e}"))
        },
    )
}

/// `POST /api/llm/probe`: ask a self-hosted OpenAI-compatible server what
/// models it serves, so the settings page can prove the address works and
/// offer a real model list instead of a free-text field.
///
/// Runs daemon-side because the server usually lives on the LAN, where the
/// browser either cannot reach it or is blocked by CORS. Nothing is stored:
/// the URL under test may be one the user has typed but not saved yet.
/// `GET /api/voices?backend=…`: a cloud TTS provider's voices, those for
/// the user's languages first. Reads the config and secrets on each call
/// so a key added a moment ago is used.
fn list_voices_hook(paths: &Paths) -> fono_net::web_settings::ListVoicesFn {
    let paths = paths.clone();
    Arc::new(move |backend| {
        let paths = paths.clone();
        Box::pin(async move {
            let known =
                fono_core::provider_catalog::find(&backend).is_some_and(|p| p.tts.is_some());
            if !known {
                return Err(format!("unknown voice provider {backend:?}"));
            }
            let cfg = Config::load(&paths.config_file()).map_err(|e| e.to_string())?;
            let secrets = Secrets::load(&paths.secrets_file()).unwrap_or_default();
            let (catalog, refresh) =
                crate::voice_list::voices(&cfg, &secrets, &paths.cache_dir, &backend, false).await;
            Ok(voices_json(&backend, &catalog, &cfg.general.languages, &refresh))
        })
    })
}

/// The `/api/voices` body. Voices made for one of `languages` come
/// first, then those that speak any language, then the rest; each group
/// keeps the provider's order.
fn voices_json(
    backend: &str,
    catalog: &fono_core::voice_catalog::VoiceCatalog,
    languages: &[String],
    refresh: &crate::voice_list::Refresh,
) -> serde_json::Value {
    let rank = |v: &fono_core::voice_catalog::VoiceInfo| {
        if v.languages.is_empty() {
            1
        } else if languages.iter().any(|l| v.speaks(l)) {
            0
        } else {
            2
        }
    };
    let mut voices: Vec<_> = catalog.voices.iter().collect();
    voices.sort_by_key(|v| rank(v));
    let problem = match refresh {
        crate::voice_list::Refresh::NoKey => "Add this provider's API key to see all its voices.",
        crate::voice_list::Refresh::Failed(_) => "The provider's voice list could not be fetched.",
        _ => "",
    };
    serde_json::json!({ "backend": backend, "voices": voices, "problem": problem })
}

fn probe_llm_hook(paths: &Paths) -> fono_net::web_settings::ProbeLlmFn {
    let secrets_path = paths.secrets_file();
    Arc::new(move |spec| {
        let secrets_path = secrets_path.clone();
        Box::pin(async move {
            let net = fono_core::config::LlmNetwork {
                url: spec.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
                model: String::new(),
                api_key_ref: spec
                    .get("api_key_ref")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned(),
            };
            let url = net.models_url();
            if url.is_empty() {
                return Err("enter a server address first".to_string());
            }

            let mut req = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .map_err(|e| format!("http client: {e}"))?
                .get(&url);
            // Optional bearer, for gateways that require one. Most local
            // servers need none, so a missing secret is not an error.
            if !net.api_key_ref.is_empty() {
                let secrets = Secrets::load(&secrets_path).unwrap_or_default();
                if let Some(token) = secrets.resolve(&net.api_key_ref) {
                    req = req.bearer_auth(token);
                }
            }

            let resp = req.send().await.map_err(|e| format!("cannot reach {url}: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(format!("{url} answered {status}"));
            }
            let body: serde_json::Value =
                resp.json().await.map_err(|e| format!("{url} returned invalid JSON: {e}"))?;

            // OpenAI shape is `{"data":[{"id":…}]}`; Ollama's native
            // `/api/tags` uses `{"models":[{"name":…}]}`. Accept both so a
            // pasted native URL still yields a useful list.
            let rows = body
                .get("data")
                .or_else(|| body.get("models"))
                .and_then(|v| v.as_array())
                .ok_or_else(|| format!("{url} returned no model list"))?;
            let mut models: Vec<String> = rows
                .iter()
                .filter_map(|m| {
                    m.get("id")
                        .or_else(|| m.get("name"))
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                })
                .collect();
            models.sort_unstable();
            Ok(serde_json::json!({ "ok": true, "count": models.len(), "models": models }))
        })
    })
}

/// `POST /api/secret/{name}`: store or clear one write-only secret.
///
/// Reloads the orchestrator in the background afterwards so a freshly pasted
/// key takes effect without a second save. Best-effort: the secret is already
/// on disk by then, so a failed reload costs a restart, never the value.
fn set_secret_hook(
    secrets_path: std::path::PathBuf,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
    wake: &crate::wake::WakeHandle,
) -> fono_net::web_settings::SetSecretFn {
    let orch = orchestrator.map(Arc::clone);
    let wake_secret = wake.clone();
    Arc::new(move |name, value| {
        let sp = &secrets_path;
        let mut s = Secrets::load(sp).map_err(|e| format!("load secrets: {e}"))?;
        if value.is_empty() {
            s.keys.remove(name);
        } else {
            s.insert(name, value);
        }
        s.save(sp).map_err(|e| format!("save secrets: {e}"))?;
        info!(
            "web settings: secret {name} {} via browser UI",
            if value.is_empty() { "cleared" } else { "updated" }
        );
        if let Some(o) = orch.clone() {
            let wake = wake_secret.clone();
            tokio::spawn(async move {
                match o.reload().await {
                    Ok(_) => wake.reload(),
                    Err(e) => warn!("web settings: reload after secret change failed: {e:#}"),
                }
            });
        }
        Ok(())
    })
}

/// How far back down the transcript to look for past tool invocations.
///
/// A tail, not the whole history: the page wants a few recent examples per
/// tool, and scanning further would cost more the longer someone has been
/// using Fono, which is exactly backwards.
const RECENT_TOOL_USES: usize = 300;

/// Tool-catalogue hooks (`/api/tools`).
///
/// The store is reopened per call — the same cheap-SQLite-open pattern the
/// config, vocabulary and speaker hooks use — so a CLI edit and a browser
/// edit stay coherent without a shared handle.
///
/// `list` never touches the network: the page must render instantly from what
/// the last discovery pass recorded, showing tools that have gone missing
/// rather than pretending they were never there. Only `discover` reaches out.
fn tool_catalog_hooks(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> (
    fono_net::web_settings::ListToolsFn,
    fono_net::web_settings::SetToolEnabledFn,
    fono_net::web_settings::DiscoverToolsFn,
    fono_net::web_settings::EditShortcutFn,
) {
    use fono_core::tool_catalog::ToolCatalogStore;

    let db = paths.tool_catalog_db();
    let cp = paths.config_file();
    let conv_db = paths.conversations_db();
    let list_tools: fono_net::web_settings::ListToolsFn = Arc::new(move || {
        let cfg = Config::load(&cp).map_err(|e| format!("load config: {e}"))?;
        let store = ToolCatalogStore::open(&db).map_err(|e| format!("open tool catalog: {e}"))?;
        // The config is the authority on which servers exist. Remove one and
        // its tools must go with it, otherwise the page lists tools from a
        // server the user has deleted and nothing can ever clear them.
        let configured: Vec<String> =
            cfg.assistant.tools.mcp.iter().map(|s| s.name.clone()).collect();
        let forgotten = store
            .forget_sources_except(&configured)
            .map_err(|e| format!("forget removed servers: {e}"))?;
        if forgotten > 0 {
            info!(target: "fono::tools", forgotten, "forgot tools from removed servers");
        }
        // When each server last actually answered, which is a different
        // question from whether it is configured — and the one someone asks
        // when a command has stopped working.
        let seen: std::collections::HashMap<String, Option<i64>> = store
            .sources()
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.name, s.last_seen))
            .collect();
        let servers: Vec<serde_json::Value> = cfg
            .assistant
            .tools
            .mcp
            .iter()
            .map(|s| {
                serde_json::json!({
                    "name": s.name,
                    "url": s.url,
                    "auth_token_ref": s.auth_token_ref,
                    "last_seen": seen.get(&s.name).copied().flatten(),
                })
            })
            .collect();
        let tools = store.all_tools().map_err(|e| format!("list tools: {e}"))?;
        let mut out = serde_json::json!({
            "enabled": cfg.assistant.tools.enabled,
            "servers": servers,
            "tools": tools,
        });
        // What has actually been asked of these tools, in the user's own
        // words, read back out of the ordinary transcript. Opened read-only
        // here and only when the user keeps conversations at all — this page
        // must not be the thing that creates a history file for someone who
        // has switched history off.
        let uses = if cfg.conversations.enabled {
            fono_core::conversations::ConversationStore::open(&conv_db)
                .and_then(|c| c.recent_tool_uses(RECENT_TOOL_USES))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        // Folded in rather than nested so the page has one payload to reason
        // about, and the settings summary and the page can never disagree.
        if let (Some(dst), serde_json::Value::Object(extras)) =
            (out.as_object_mut(), crate::actions::page_extras(&cfg, &store, &uses))
        {
            dst.extend(extras);
        }
        Ok(out)
    });

    let db = paths.tool_catalog_db();
    let toggle_orch = orchestrator.map(Arc::clone);
    let set_tool_enabled: fono_net::web_settings::SetToolEnabledFn =
        Arc::new(move |source, name, enabled| {
            let store =
                ToolCatalogStore::open(&db).map_err(|e| format!("open tool catalog: {e}"))?;
            store.set_enabled(source, name, enabled).map_err(|e| format!("set tool: {e}"))?;
            info!(
                "web settings: tool {source}/{name} {} via browser UI",
                if enabled { "enabled" } else { "disabled" }
            );
            // The enabled set is part of the prompt the assistant reads before
            // it can answer anything, so a toggle invalidates the warm copy.
            // Re-warm now rather than leaving the cost to whoever speaks next —
            // which, having just flipped a switch in the browser, is very
            // likely the same person about to test it.
            if let Some(orch) = &toggle_orch {
                orch.rewarm_assistant_head();
            }
            Ok(())
        });

    // Neither edit touches the prompt, so neither costs a re-warm: the phrases
    // are Fono's own shortcut to skipping the assistant, and the assistant is
    // never told they exist.
    let db = paths.tool_catalog_db();
    let edit_shortcut: fono_net::web_settings::EditShortcutFn = Arc::new(move |phrase, also| {
        let store = ToolCatalogStore::open(&db).map_err(|e| format!("open tool catalog: {e}"))?;
        if let Some(also) = also {
            store.add_phrase(phrase, also).map_err(|e| format!("add phrase: {e}"))?;
            info!("web settings: {also:?} now also stands for what {phrase:?} runs");
        } else {
            store.forget_phrase(phrase).map_err(|e| format!("forget phrase: {e}"))?;
            info!("web settings: forgot the phrase {phrase:?}");
        }
        Ok(())
    });

    let discover_tools = discover_tools_hook(paths, orchestrator);
    (list_tools, set_tool_enabled, discover_tools, edit_shortcut)
}

/// `POST /api/tools/discover`: ask every configured MCP server what it
/// offers and fold the answers into the catalogue.
///
/// Servers are contacted independently and one failure never sinks the pass —
/// an unreachable server yields an `error` in its summary row while the
/// others still reconcile. Reconcile never deletes and never resets the
/// user's choices, so a server that is down simply has its tools marked
/// unavailable until it returns.
fn discover_tools_hook(
    paths: &Paths,
    orchestrator: Option<&Arc<SessionOrchestrator>>,
) -> fono_net::web_settings::DiscoverToolsFn {
    let db = paths.tool_catalog_db();
    let config_path = paths.config_file();
    let secrets_path = paths.secrets_file();
    let orch = orchestrator.map(Arc::clone);
    Arc::new(move |probe| {
        let db = db.clone();
        let config_path = config_path.clone();
        let secrets_path = secrets_path.clone();
        let orch = orch.clone();
        Box::pin(async move {
            let secrets = Secrets::load(&secrets_path).unwrap_or_default();

            // Probe mode: try one server the user has typed but not saved.
            // Nothing is written, so a wrong address cannot leave debris in
            // the catalogue — the whole point of testing before committing.
            if let Some(spec) = probe {
                let server = fono_core::config::McpClientServer {
                    name: spec.get("name").and_then(|v| v.as_str()).unwrap_or("server").to_owned(),
                    url: spec.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
                    auth_token_ref: spec
                        .get("auth_token_ref")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                };
                let found = ask_server(&server, &secrets).await?;
                return Ok(serde_json::json!({
                    "probe": true,
                    "server_name": found.server.name,
                    "server_version": found.server.version,
                    "count": found.tools.len(),
                    "tools": found.tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
                }));
            }

            refresh_all_servers(&db, &config_path, &secrets, orch.as_ref()).await
        })
    })
}

/// Ask every configured server what it offers, fold the answers into the
/// catalogue, and re-warm the prompt cache only if something moved.
///
/// Shared by `POST /api/tools/discover` and the once-at-startup refresh, so
/// the two can never drift apart — a house that looks right in the settings
/// page is the same house the assistant was handed at boot.
async fn refresh_all_servers(
    db: &std::path::Path,
    config_path: &std::path::Path,
    secrets: &Secrets,
    orch: Option<&Arc<SessionOrchestrator>>,
) -> std::result::Result<serde_json::Value, String> {
    use fono_core::tool_catalog::ToolCatalogStore;

    let cfg = Config::load(config_path).map_err(|e| format!("load config: {e}"))?;
    if cfg.assistant.tools.mcp.is_empty() {
        return Err("no MCP servers configured — add one first".to_string());
    }

    let mut summaries = Vec::new();
    // Whether anything the assistant reads before it can answer has
    // moved. Accumulated across servers so one re-warm covers them all.
    let mut prompt_dirty = false;
    for server in &cfg.assistant.tools.mcp {
        let found = match ask_server(server, secrets).await {
            Ok(d) => d,
            Err(e) => {
                warn!("tool discovery: {} unreachable: {e}", server.name);
                summaries.push(serde_json::json!({ "server": server.name, "error": e }));
                continue;
            }
        };
        let tools = classify_all(&found);
        let store = ToolCatalogStore::open(db).map_err(|e| format!("open tool catalog: {e}"))?;
        let mut report = store
            .reconcile(&server.name, "sse", &tools)
            .map_err(|e| format!("reconcile {}: {e}", server.name))?;
        // Remember the areas too. Without them the model invents a
        // name — asked in Romanian it sends "bucătărie" to a house
        // whose areas are all in English, and nothing happens.
        match store.set_place_names(&server.name, &found.places) {
            // The area list is part of the prompt, so an area appearing
            // or disappearing makes the warm prefix stale exactly as a
            // new tool does.
            Ok(changed) => report.prompt_dirty |= changed,
            Err(e) => {
                warn!("tool discovery: cannot store area names for {}: {e}", server.name);
            }
        }
        // And the devices, each with the kind of thing it is. The home only
        // matches a name exactly, so a lamp called "Office outdoor light"
        // cannot be found by asking for "outdoor light" or "outdoor office
        // light". The kind is what lets Fono later offer the model only the
        // kinds this home actually contains.
        match store.set_devices(&server.name, &found.devices) {
            Ok(changed) => report.prompt_dirty |= changed,
            Err(e) => {
                warn!("tool discovery: cannot store device names for {}: {e}", server.name);
            }
        }
        prompt_dirty |= report.prompt_dirty;
        info!(
            "tool discovery: {} reported {} tool(s) ({} new, {} changed, {} missing)",
            server.name,
            tools.len(),
            report.added.len(),
            report.schema_changed.len(),
            report.went_missing.len(),
        );
        summaries.push(serde_json::json!({
            "server": server.name,
            "server_name": found.server.name,
            "server_version": found.server.version,
            "count": tools.len(),
            "report": report,
        }));
    }
    // Connecting a server is the user saying they want it used. A
    // separate master switch that silently stays off would leave
    // them with a configured server that does nothing and no clue
    // why, so a successful connection turns the feature on.
    if summaries.iter().any(|s| s.get("error").is_none()) && !cfg.assistant.tools.enabled {
        let mut cfg = cfg;
        cfg.assistant.tools.enabled = true;
        if let Err(e) = cfg.save(config_path) {
            warn!("tool discovery: could not switch tool use on: {e}");
        }
        // Switching tool use on adds the whole catalogue to what the
        // assistant reads, so the warm prefix is certainly stale.
        prompt_dirty = true;
    }
    // Discovery is the biggest thing that can move the prompt: new
    // tools, new areas, new device names, all of which the assistant
    // reads before it can answer. Re-warm so the first command after
    // connecting a house does not pay for the whole catalogue — but
    // only when something actually moved. Re-warming a prefix that
    // did not change throws away a good cache and makes the next
    // command wait half a minute for an identical result.
    if prompt_dirty {
        if let Some(orch) = orch {
            orch.rewarm_assistant_head();
        }
    } else {
        info!("tool discovery: nothing changed; keeping the warm prompt cache");
    }
    Ok(serde_json::json!({ "servers": summaries }))
}

/// Ask one server what it offers. Errors are strings because they are shown
/// to the user in the browser, not logged and swallowed.
async fn ask_server(
    server: &fono_core::config::McpClientServer,
    secrets: &Secrets,
) -> std::result::Result<fono_assistant::mcp_client::Discovery, String> {
    use fono_assistant::mcp_client::{discover, McpEndpoint};

    let key = server.token_ref();
    let token = secrets.resolve(&key);
    if token.is_none() && !key.is_empty() {
        // Not fatal: plenty of MCP servers need no auth. The attempt will
        // fail with the server's own 401 if this one does, which is a
        // better message than a guess.
        info!("tool discovery: no secret named {key}; trying {} unauthenticated", server.name);
    }
    let ep =
        McpEndpoint { url: server.sse_url(), token, timeout: std::time::Duration::from_secs(20) };
    discover(&ep).await.map_err(|e| format!("{e:#}"))
}

fn classify_all(
    found: &fono_assistant::mcp_client::Discovery,
) -> Vec<fono_core::tool_catalog::DiscoveredTool> {
    use fono_core::tool_catalog::{classify, pick_readback_tool, DiscoveredTool};

    let names: Vec<String> = found.tools.iter().map(|t| t.name.clone()).collect();
    let readback = pick_readback_tool(&names);
    found
        .tools
        .iter()
        .map(|t| {
            let (capability, verify_class, readback_tool) = classify(&t.name, readback.as_deref());
            DiscoveredTool {
                description: t.description.clone(),
                name: t.name.clone(),
                schema: t.schema.clone(),
                capability,
                verify_class,
                readback_tool,
            }
        })
        .collect()
}

/// The voice a `/v1/audio/speech` request asks for, if it should be used.
/// A client that names a provider (the settings panel does) means the
/// voice it sends. A generic OpenAI client always sends one of OpenAI's
/// voices, so then the voice counts only when the selected provider
/// offers it; otherwise the configured voice is used.
fn speech_request_voice(
    model: &str,
    voice: Option<String>,
    backend: &fono_core::config::TtsBackend,
) -> Option<String> {
    let named = fono_core::config::Tts::speech_route_names_provider(model);
    let palette =
        fono_core::provider_catalog::tts_palette(fono_core::providers::tts_backend_str(backend));
    voice.filter(|v| named || palette.by_backend_id(v).is_some())
}

/// OpenAI-compatible `POST /v1/audio/speech` handler for the settings server.
/// Loads the current config + secrets fresh on each request (so a config
/// change or a newly-added cloud key takes effect without a daemon restart),
/// resolves the request's `model` route selector against the configured
/// `[tts]` backend, builds the selected engine, synthesizes `input`, and
/// encodes the PCM to WAV (default) or raw signed-16 PCM. The browser test
/// box and any off-the-shelf OpenAI client share this one path.
fn speech_hook(
    config_path: std::path::PathBuf,
    secrets_path: std::path::PathBuf,
    voices_dir: std::path::PathBuf,
) -> fono_net::web_settings::SpeechFn {
    Arc::new(move |body: serde_json::Value| {
        let config_path = config_path.clone();
        let secrets_path = secrets_path.clone();
        let voices_dir = voices_dir.clone();
        Box::pin(async move {
            let input = body.get("input").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            if input.trim().is_empty() {
                return Err("`input` is required".to_string());
            }
            let model = body.get("model").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let voice = body
                .get("voice")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let format =
                body.get("response_format").and_then(|v| v.as_str()).unwrap_or("wav").to_string();
            if !matches!(format.as_str(), "wav" | "pcm") {
                return Err(format!(
                    "unsupported response_format '{format}'; this endpoint encodes only \
                     'wav' and 'pcm' (proxied cloud providers may offer more)"
                ));
            }

            let cfg = Config::load(&config_path).map_err(|e| format!("load config: {e}"))?;
            let secrets = Secrets::load(&secrets_path).unwrap_or_default();
            let mut tts_cfg = cfg.tts.resolve_speech_route(&model)?;
            if let Some(v) = speech_request_voice(&model, voice, &tts_cfg.backend) {
                // Local engines read the voice/speaker from `[tts.local].voice`;
                // cloud backends from the top-level `[tts].voice`.
                if tts_cfg.backend == fono_core::config::TtsBackend::Local {
                    tts_cfg.local.voice = v;
                } else {
                    tts_cfg.voice = v;
                }
            }
            let languages = cfg.general.languages.clone();

            // Download the requested local voice/pack on demand when it's
            // missing, so testing an engine that isn't the configured one (or
            // a first-ever local synthesis) doesn't fail with "voice not
            // downloaded" — no daemon restart required. Cloud backends need
            // no local assets, so they skip this.
            #[cfg(feature = "tts-local")]
            if tts_cfg.backend == fono_core::config::TtsBackend::Local {
                crate::models::ensure_local_tts_route(&voices_dir, &tts_cfg.local, &languages)
                    .await
                    .map_err(|e| format!("preparing local voice: {e:#}"))?;
            }

            // Building a local engine loads ONNX models (blocking); do it off
            // the async accept loop. Cloud clients construct cheaply but this
            // is uniform and harmless.
            let backend = tokio::task::spawn_blocking(move || {
                fono_tts::build_tts(&tts_cfg, &secrets, &languages, &voices_dir)
            })
            .await
            .map_err(|e| format!("synthesis task panicked: {e}"))?
            .map_err(|e| format!("{e:#}"))?
            .ok_or_else(|| "TTS is disabled ([tts].backend = none)".to_string())?;

            // Speak piece by piece and send each piece as it is made. The
            // first piece is awaited here, so a failure before any audio
            // (a bad key, an unknown voice) still comes back as an error.
            let mut audio = fono_tts::synthesize_in_pieces(backend, input.trim(), None, None);
            let first = loop {
                match futures::StreamExt::next(&mut audio).await {
                    Some(Ok(c)) if c.pcm.is_empty() && !c.is_final => {}
                    Some(Ok(c)) => break c,
                    Some(Err(e)) => return Err(format!("synthesis failed: {e:#}")),
                    None => return Err("synthesis produced no audio".to_string()),
                }
            };
            let wav = format != "pcm";
            let mut head = if wav {
                fono_core::wav::streaming_wav_header(first.sample_rate)
            } else {
                Vec::new()
            };
            head.extend(fono_core::wav::encode_pcm_s16le(&first.pcm));
            let rest = futures::StreamExt::scan(audio, (), |(), chunk| {
                futures::future::ready(match chunk {
                    Ok(c) => Some(fono_core::wav::encode_pcm_s16le(&c.pcm)),
                    Err(e) => {
                        warn!("speech: synthesis failed after audio started: {e:#}");
                        None
                    }
                })
            });
            let head = futures::stream::once(futures::future::ready(head));
            let body = futures::StreamExt::boxed(futures::StreamExt::chain(head, rest));
            let content_type = if wav { "audio/wav" } else { "audio/pcm" };
            Ok((content_type.to_string(), body))
        })
    })
}

/// OpenAI-compatible `POST /v1/audio/transcriptions` handler for the LLM
/// server. Loads config + secrets fresh per request, optionally overrides
/// the configured `[stt]` backend from the request's `model` field, decodes
/// the uploaded WAV to mono PCM, and drives the resolved STT backend. The
/// upload is decoded in-process (no audio-decoding dependency): only 16-bit
/// PCM WAV is accepted, matching what Fono itself and common OpenAI clients
/// emit.
fn transcribe_hook(
    config_path: std::path::PathBuf,
    secrets_path: std::path::PathBuf,
    whisper_models_dir: std::path::PathBuf,
) -> fono_net::TranscribeProvider {
    Arc::new(move |req: fono_net::TranscribeRequest| {
        let config_path = config_path.clone();
        let secrets_path = secrets_path.clone();
        let whisper_models_dir = whisper_models_dir.clone();
        Box::pin(async move {
            if req.audio.is_empty() {
                return Err("`file` upload is empty".to_string());
            }
            let cfg = Config::load(&config_path).map_err(|e| format!("load config: {e}"))?;
            let secrets = Secrets::load(&secrets_path).unwrap_or_default();
            let mut stt_cfg = cfg.stt.clone();
            // A non-empty `model` whose first path segment names a known STT
            // backend selects that backend for this request; otherwise the
            // configured `[stt]` backend is used. The optional `provider/model`
            // suffix (e.g. `openrouter/openai/whisper-large-v3-turbo`) sets the
            // cloud model override.
            let route = req.model.trim();
            if !route.is_empty() {
                let (head, rest) = route.split_once('/').unwrap_or((route, ""));
                if let Some(backend) = stt_backend_from_token(head) {
                    stt_cfg.backend = backend;
                    if !rest.is_empty() {
                        match stt_cfg.cloud.as_mut() {
                            Some(cloud) => cloud.model = rest.to_string(),
                            None => {
                                stt_cfg.cloud = Some(fono_core::config::SttCloud {
                                    provider: head.to_string(),
                                    api_key_ref: String::new(),
                                    model: rest.to_string(),
                                });
                            }
                        }
                    }
                }
            }

            let (pcm, sample_rate) = fono_core::wav::decode_wav(&req.audio)
                .map_err(|e| format!("decode upload: {e}"))?;
            let general = cfg.general.clone();
            let lang = req.language.clone();
            let stt = tokio::task::spawn_blocking(move || {
                fono_stt::build_stt(&stt_cfg, &general, &secrets, &whisper_models_dir)
            })
            .await
            .map_err(|e| format!("transcription task panicked: {e}"))?
            .map_err(|e| format!("{e:#}"))?;

            let out = stt
                .transcribe(&pcm, sample_rate, lang.as_deref())
                .await
                .map_err(|e| format!("transcription failed: {e:#}"))?;
            Ok(out.text)
        })
    })
}

/// Map a `/v1/audio/transcriptions` `model` route token to an STT backend,
/// or `None` when the token doesn't name one (caller then keeps the
/// configured backend). Kept in lockstep with [`fono_core::config::SttBackend`].
fn stt_backend_from_token(token: &str) -> Option<fono_core::config::SttBackend> {
    use fono_core::config::SttBackend;
    Some(match token.to_ascii_lowercase().as_str() {
        "local" | "whisper" => SttBackend::Local,
        "groq" => SttBackend::Groq,
        "openai" => SttBackend::OpenAI,
        "openrouter" => SttBackend::OpenRouter,
        "deepgram" => SttBackend::Deepgram,
        "cartesia" => SttBackend::Cartesia,
        "elevenlabs" => SttBackend::ElevenLabs,
        "gemini" => SttBackend::Gemini,
        "speechmatics" => SttBackend::Speechmatics,
        "wyoming" => SttBackend::Wyoming,
        _ => return None,
    })
}

/// Page-metadata hook for the web settings server. Split out of
/// [`web_settings_hooks`] to keep it under clippy's `too_many_lines`.
fn meta_hook(
    config_path: std::path::PathBuf,
    secrets_path: std::path::PathBuf,
    llm_models_dir: std::path::PathBuf,
    registry: Option<fono_net::discovery::Registry>,
    orchestrator: Option<Arc<SessionOrchestrator>>,
) -> fono_net::web_settings::MetaFn {
    Arc::new(move || {
        use fono_core::providers as p;
        let mut names = std::collections::BTreeSet::new();
        for b in p::all_stt_backends() {
            names.insert(p::stt_key_env(&b));
        }
        for b in p::all_llm_backends() {
            names.insert(p::llm_key_env(&b));
        }
        for b in p::all_tts_backends() {
            names.insert(p::tts_key_env(&b));
        }
        names.remove("");
        let secrets = Secrets::load(&secrets_path).unwrap_or_default();
        // Keys that come from the environment work without being saved here.
        let env_keys: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| !secrets.has_in_file(n) && secrets.resolve(n).is_some())
            .collect();
        // Inbound-auth toggle state so the UI can render the on/off switch
        // and warn when a server is exposed with auth off.
        let cfg = Config::load(&config_path).unwrap_or_default();
        let mut statuses: serde_json::Map<String, serde_json::Value> = names
            .into_iter()
            .map(|n| (n.to_string(), serde_json::Value::Bool(secrets.has_in_file(n))))
            .collect();
        // Tool-server tokens are named by the user, not drawn from the
        // provider catalogue, so they have to be added explicitly — otherwise
        // the page reports a token that is present as "not set". The
        // environment counts too: the Home Assistant app passes its token
        // that way.
        for s in &cfg.assistant.tools.mcp {
            let key = s.token_ref();
            if !key.is_empty() {
                let set = secrets.resolve(&key).is_some();
                statuses.insert(key, serde_json::Value::Bool(set));
            }
        }
        // ESPHome devices that may be voice satellites, for adding one as a
        // speaker: its name and where its API key goes. A device does not
        // say what it is, so this goes by the chip: voice satellites are
        // built on the ESP32-S3 and ESP32-P4. A device that already has a
        // key is listed whatever its chip.
        let esphome: Vec<serde_json::Value> = registry
            .as_ref()
            .map(fono_net::discovery::Registry::snapshot)
            .unwrap_or_default()
            .into_iter()
            .filter(|peer| peer.kind == fono_net::discovery::PeerKind::Esphome)
            .filter_map(|peer| {
                let key = fono_core::config::NetworkSpeaker::esphome_key_name(&peer.name);
                let has_key = secrets.resolve(&key).is_some();
                let board = peer.model.unwrap_or_default().to_ascii_lowercase();
                if !has_key && !board.contains("s3") && !board.contains("p4") {
                    return None;
                }
                statuses.insert(key.clone(), has_key.into());
                Some(serde_json::json!({ "name": peer.name, "key": key }))
            })
            .collect();
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "config_path": config_path.display().to_string(),
            "secrets": statuses,
            "env_keys": env_keys,
            "assistant_ready": orchestrator.as_ref().is_some_and(|o| o.assistant_ready()),
            "downloading": MODELS_DOWNLOADING.load(std::sync::atomic::Ordering::SeqCst),
            "esphome": esphome,
            "auth": {
                "llm": cfg.server.llm.auth,
                "web": cfg.server.web.auth,
                "llm_enabled": cfg.server.llm.enabled,
                "web_enabled": cfg.server.web.enabled,
            },
            "tts_local": tts_local_meta(),
            "tts_cloud": tts_cloud_meta(&secrets),
            // Network speakers for the "Speak on" picker; `label` is the
            // menu text, the rest is what goes into `[tts.speak_on]`.
            "speak_on": speak_on_choices(cfg.tts.speak_on.as_ref(), registry.as_ref())
                .into_iter()
                .map(|(s, label)| serde_json::json!({
                    "kind": s.kind.as_str(), "name": s.name, "id": s.id, "address": s.address,
                    "members": s.members, "label": label,
                }))
                .collect::<Vec<_>>(),
            "llm_local": llm_local_meta(&llm_models_dir),
            "defaults": {
                "polish_prompt_main": fono_core::config::default_prompt_main(),
                "polish_prompt_advanced": fono_core::config::default_prompt_advanced(),
                "assistant_prompt": fono_core::config::default_assistant_prompt(),
            },
        })
    })
}

/// On-device LLM catalogue for the settings UI: every GGUF the registry
/// knows, whether it is already downloaded, and its approximate size.
/// Feeds the Cleanup / Assistant "Local" model dropdown, so a typo can no
/// longer hide until first use, and the user can see what a pick will cost
/// to fetch before choosing it.
fn llm_local_meta(models_dir: &std::path::Path) -> serde_json::Value {
    let models: Vec<serde_json::Value> = fono_polish::LOCAL_LLM_MODELS
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.name,
                "display_name": m.display_name,
                "approx_mb": m.approx_mb,
                "installed": models_dir.join(format!("{}.gguf", m.name)).exists(),
            })
        })
        .collect();
    serde_json::json!({ "models": models })
}

/// Local-TTS engine + voice metadata for the settings UI: the engine picker
/// options (`supertonic`/`piper`/`kokoro`) and, per engine, the
/// selectable voices from the compiled-in catalog (Supertonic exposes its
/// numeric speakers). Consumed by the Voice section's engine cards + voice
/// dropdown. Empty voice lists on the non-`tts-local` build are fine — the UI
/// simply shows the engine with no presets.
#[cfg(feature = "tts-local")]
fn tts_local_meta() -> serde_json::Value {
    let voices_for = |engine: &str| -> Vec<serde_json::Value> {
        fono_tts::voices::for_engine(engine)
            .unwrap_or_default()
            .into_iter()
            .map(|v| {
                serde_json::json!({
                    "id": v.name,
                    "language": v.language,
                    "gender": v.gender().as_str(),
                })
            })
            .collect()
    };
    // Supertonic ships 10 numeric speakers in one shared pack.
    let supertonic_voices: Vec<serde_json::Value> = (0..10)
        .map(|i| serde_json::json!({ "id": i.to_string(), "language": "multi", "gender": "neutral" }))
        .collect();
    serde_json::json!({
        "engines": [
            { "id": "supertonic", "label": "Supertonic (recommended)", "voices": supertonic_voices },
            { "id": "piper", "label": "Piper", "voices": voices_for("piper") },
            { "id": "kokoro", "label": "Kokoro", "voices": voices_for("kokoro") },
        ]
    })
}

#[cfg(not(feature = "tts-local"))]
fn tts_local_meta() -> serde_json::Value {
    serde_json::json!({ "engines": [] })
}

/// Cloud-TTS provider metadata for the settings UI test box: every catalog
/// provider that offers TTS, whether its API key is currently resolvable
/// (so the UI can grey out un-keyed providers), its default voice, and its
/// curated voice palette. Key *values* are never exposed — only a boolean.
fn tts_cloud_meta(secrets: &Secrets) -> serde_json::Value {
    let providers: Vec<serde_json::Value> = fono_core::provider_catalog::CLOUD_PROVIDERS
        .iter()
        .filter_map(|p| {
            let tts = p.tts.as_ref()?;
            let voices: Vec<serde_json::Value> = tts
                .voices
                .iter()
                .map(|v| serde_json::json!({ "id": v.backend_id, "gender": v.gender.as_str() }))
                .collect();
            Some(serde_json::json!({
                "id": p.id,
                "display_name": p.display_name,
                "has_key": secrets.resolve(p.key_env).is_some(),
                "default_voice": tts.default_voice,
                "voices": voices,
            }))
        })
        .collect();
    serde_json::json!({ "providers": providers })
}

/// Vocabulary read/write hooks for the web settings server. Split out of
/// [`web_settings_hooks`] to keep it under clippy's `too_many_lines`.
fn vocabulary_hooks(
    paths: &Paths,
) -> (fono_net::web_settings::GetVocabularyFn, fono_net::web_settings::PutVocabularyFn) {
    let vp = paths.vocabulary_file();
    let get_vocabulary: fono_net::web_settings::GetVocabularyFn = Arc::new(move || {
        let file = fono_core::correction::VocabularyFile::load(&vp)
            .map_err(|e| format!("load vocabulary: {e}"))?;
        serde_json::to_value(&file).map_err(|e| format!("serialize vocabulary: {e}"))
    });

    let vp = paths.vocabulary_file();
    let put_vocabulary: fono_net::web_settings::PutVocabularyFn = Arc::new(move |value| {
        let file: fono_core::correction::VocabularyFile =
            serde_json::from_value(value).map_err(|e| format!("invalid vocabulary: {e}"))?;
        // Same validation the dictation pipeline's loader applies.
        let table = file.to_table()?;
        if let Some(dir) = vp.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create config dir: {e}"))?;
        }
        file.save(&vp).map_err(|e| format!("save vocabulary: {e}"))?;
        info!("web settings: vocabulary saved via browser UI ({} rule(s))", table.len());
        // No reload needed: the table is re-read at each dictation start.
        Ok(format!("saved {} rule(s); active from the next dictation", table.len()))
    });

    (get_vocabulary, put_vocabulary)
}

/// Enrolled-speaker metadata hooks (list / rename / delete). The store is
/// reopened per call — same cheap-SQLite-open pattern as the config and
/// vocabulary hooks — so a `fono speaker` CLI edit and a browser edit stay
/// coherent without a shared handle. Voice-print embeddings never cross
/// this boundary: `list` projects [`SpeakerView`] down to metadata only.
/// The settings page's view of coding agents, its Test button, and what
/// each enrolled voice may do.
fn agent_hooks(
    paths: &Paths,
) -> (
    fono_net::web_settings::ListAgentsFn,
    fono_net::web_settings::TestAgentFn,
    fono_net::web_settings::SetSpeakerAccessFn,
) {
    let p = paths.clone();
    let list_agents: fono_net::web_settings::ListAgentsFn = Arc::new(move || {
        let known: Vec<serde_json::Value> = crate::agent_jobs::known(&p)
            .into_iter()
            .map(|k| {
                serde_json::json!({
                    "name": k.name, "label": k.label, "command": k.command,
                    "installed": k.installed, "install": k.install,
                })
            })
            .collect();
        let jobs =
            crate::agent_jobs::global().map(crate::agent_jobs::Jobs::running).unwrap_or_default();
        Ok(serde_json::json!({ "known": known, "jobs": jobs }))
    });
    let p = paths.clone();
    let test_agent: fono_net::web_settings::TestAgentFn = Arc::new(move |body| {
        let p = p.clone();
        Box::pin(async move {
            let name = body.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let mut cfg = fono_core::Config::load(&p.config_file()).unwrap_or_default();
            // The page's unsaved settings for this agent, when it sent them.
            if let Some(entry) = body.get("entry").filter(|e| !e.is_null()) {
                let mut entry: fono_core::config::DelegateAgent =
                    serde_json::from_value(entry.clone()).map_err(|e| format!("{e}"))?;
                name.clone_into(&mut entry.name);
                cfg.delegate.retain(|e| e.name != name);
                cfg.delegate.insert(0, entry);
            }
            let agent = crate::agent_cli::find(&cfg, &p, &name).map_err(|e| format!("{e:#}"))?;
            let checked = crate::agent_cli::check(&agent, false).await;
            Ok(serde_json::json!({ "steps": checked.steps, "failed": checked.failed }))
        })
    });
    let db = paths.speakers_db();
    let set_speaker_access: fono_net::web_settings::SetSpeakerAccessFn =
        Arc::new(move |id, tools, agents| {
            let store = fono_core::speakers::SpeakerStore::open(&db)
                .map_err(|e| format!("open speakers db: {e}"))?;
            store.set_access(id, tools, agents).map_err(|e| format!("{e}"))?;
            info!("web settings: what speaker {id} may do by voice changed");
            Ok(())
        });
    (list_agents, test_agent, set_speaker_access)
}

fn speaker_hooks(
    paths: &Paths,
) -> (
    fono_net::web_settings::ListSpeakersFn,
    fono_net::web_settings::RenameSpeakerFn,
    fono_net::web_settings::DeleteSpeakerFn,
    fono_net::web_settings::EnrollSpeakerFn,
    fono_net::web_settings::CalibrateSpeakerFn,
) {
    use fono_core::speakers::SpeakerStore;

    let db = paths.speakers_db();
    let list_speakers: fono_net::web_settings::ListSpeakersFn = Arc::new(move || {
        let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
        let rows = store.list_speakers().map_err(|e| format!("list speakers: {e}"))?;
        let access = store.access().unwrap_or_default();
        let speakers: Vec<serde_json::Value> = rows
            .into_iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "name": s.name,
                    "utterance_count": s.utterance_count,
                    "created_at": s.created_at,
                    "updated_at": s.updated_at,
                    "calibrated": s.calibration.is_some(),
                    "total_secs": s.total_secs,
                    "source_count": s.source_count,
                    "tools": access.iter().find(|(id, _)| *id == s.id).is_none_or(|(_, a)| a.tools),
                    "agents": access.iter().find(|(id, _)| *id == s.id).is_none_or(|(_, a)| a.agents),
                })
            })
            .collect();
        Ok(serde_json::json!({ "speakers": speakers }))
    });

    let db = paths.speakers_db();
    let rename_speaker: fono_net::web_settings::RenameSpeakerFn = Arc::new(move |id, name| {
        let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
        store.rename(id, name).map_err(|e| format!("rename speaker: {e}"))?;
        info!("web settings: speaker {id} renamed via browser UI");
        Ok(())
    });

    let db = paths.speakers_db();
    let delete_speaker: fono_net::web_settings::DeleteSpeakerFn = Arc::new(move |id| {
        let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
        store.remove(id).map_err(|e| format!("remove speaker: {e}"))?;
        info!("web settings: speaker {id} removed via browser UI");
        Ok(())
    });

    let enroll_speaker = enroll_speaker_hook(paths);
    let calibrate_speaker = calibrate_speaker_hook(paths);

    (list_speakers, rename_speaker, delete_speaker, enroll_speaker, calibrate_speaker)
}

/// The utterance-list hook (`GET /api/speakers/{id}/utterances`): returns each
/// enrolled clip's capture-time quality metrics plus an on-demand consistency
/// score (its cosine to the centroid of the others — relational, so never
/// stored), and a suggested prune set that honours the coverage floor. Never
/// moves the raw voice-print embeddings over the wire.
fn list_utterances_hook(paths: &Paths) -> fono_net::web_settings::ListUtterancesFn {
    use fono_core::speakers::{suggest_prune, SpeakerStore, PRUNE_MIN_CLIPS, PRUNE_MIN_SECS};
    let db = paths.speakers_db();
    Arc::new(move |id| {
        let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
        let utts = store.utterances(id).map_err(|e| format!("list utterances: {e}"))?;
        let embeddings: Vec<Vec<f32>> = utts.iter().map(|u| u.embedding.clone()).collect();
        let consistency = fono_audio::speaker::consistency_scores(&embeddings);
        let suggested = suggest_prune(&utts, &consistency);
        let rows: Vec<serde_json::Value> = utts
            .iter()
            .zip(consistency.iter())
            .map(|(u, c)| {
                serde_json::json!({
                    "id": u.id,
                    "capture_source": u.capture_source,
                    "created_at": u.created_at,
                    "duration_secs": u.quality.duration_secs,
                    "loudness_dbfs": u.quality.loudness_dbfs,
                    "snr_db": u.quality.snr_db,
                    "consistency": c,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "utterances": rows,
            "suggested_prune": suggested,
            "floor": { "min_clips": PRUNE_MIN_CLIPS, "min_secs": PRUNE_MIN_SECS },
        }))
    })
}

/// The utterance-delete hook (`DELETE /api/speakers/{id}/utterances/{uid}`):
/// removes one enrolled clip, refusing to delete the speaker's last remaining
/// one (an empty profile can verify nothing — delete the speaker instead).
fn delete_utterance_hook(paths: &Paths) -> fono_net::web_settings::DeleteUtteranceFn {
    use fono_core::speakers::SpeakerStore;
    let db = paths.speakers_db();
    Arc::new(move |speaker_id, utterance_id| {
        let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
        let count =
            store.utterance_count(speaker_id).map_err(|e| format!("count utterances: {e}"))?;
        if count <= 1 {
            return Err("cannot remove the last voice sample — delete the speaker instead".into());
        }
        store.remove_utterance(utterance_id).map_err(|e| format!("remove utterance: {e}"))?;
        info!("web settings: utterance {utterance_id} of speaker {speaker_id} pruned via UI");
        Ok(())
    })
}

/// The browser-enrollment hook (`POST /api/speakers`): decode PCM, embed off
/// the accept loop, self-match against the profile so far, then persist the
/// voice print plus its intrinsic capture-quality metrics. Split out of
/// [`speaker_hooks`] to keep each function within the line budget.
fn enroll_speaker_hook(paths: &Paths) -> fono_net::web_settings::EnrollSpeakerFn {
    use fono_core::speakers::SpeakerStore;
    let db = paths.speakers_db();
    let cache_dir = paths.cache_dir.clone();
    let config_path = paths.config_file();
    Arc::new(move |body| {
        let db = db.clone();
        let cache_dir = cache_dir.clone();
        let config_path = config_path.clone();
        Box::pin(async move {
            let name = body
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "body must include a non-empty \"name\"".to_string())?
                .to_owned();
            let b64 = body
                .get("audio_pcm16")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "body must include base64 \"audio_pcm16\"".to_string())?;
            let sample_rate = u32::try_from(
                body.get("sample_rate").and_then(serde_json::Value::as_u64).unwrap_or(16_000),
            )
            .map_err(|_| "invalid sample_rate".to_string())?;
            let capture_source =
                body.get("capture_source").and_then(|v| v.as_str()).unwrap_or("browser").to_owned();
            let quality = fono_core::speakers::UtteranceQuality {
                duration_secs: body
                    .get("duration_secs")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                loudness_dbfs: body
                    .get("loudness_dbfs")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                snr_db: body.get("snr_db").and_then(serde_json::Value::as_f64).map(|v| v as f32),
            };
            let pcm = decode_pcm16(b64)?;

            // Embed off the accept loop: model fetch is async; the ort run is
            // CPU-bound, so it goes through spawn_blocking inside the helper.
            let embedding =
                embed_enrollment_pcm(&config_path, &cache_dir, pcm, sample_rate).await?;

            let store = SpeakerStore::open(&db).map_err(|e| format!("open speakers db: {e}"))?;
            let speaker = match store
                .get_speaker_by_name(&name)
                .map_err(|e| format!("look up speaker: {e}"))?
            {
                Some(s) => s,
                None => store.add_speaker(&name).map_err(|e| format!("add speaker: {e}"))?,
            };
            // Self-match: how well this clip matches the profile built so far
            // (prior utterances only). None on the first sample — nothing to
            // compare against yet. Catches silence / wrong-speaker / dead-mic
            // clips before they poison the centroid.
            let prior =
                store.utterances(speaker.id).map_err(|e| format!("load utterances: {e}"))?;
            let self_match = speaker_self_match(&embedding, &prior);
            store
                .add_utterance_with_quality(speaker.id, &embedding, &capture_source, quality)
                .map_err(|e| format!("store voice print: {e}"))?;
            let count =
                store.utterance_count(speaker.id).map_err(|e| format!("count utterances: {e}"))?;
            info!(
                "web settings: enrolled voice sample for speaker '{}' (id {}, now {count} sample(s))",
                speaker.name, speaker.id
            );
            Ok(serde_json::json!({
                "ok": true,
                "speaker": {
                    "id": speaker.id,
                    "name": speaker.name,
                    "utterance_count": count,
                },
                "embedding_dim": embedding.len(),
                "self_match": self_match,
            }))
        })
    })
}

/// The "test my voice" calibration hook (`POST /api/speakers/{id}/calibrate`):
/// decode the held-out genuine clips, hand them to [`run_calibration`] which
/// embeds them, scores genuine-vs-own-centroid and impostor-vs-cohort, persists
/// the resulting `Calibration`, and returns the score distributions + EER +
/// recommended thresholds + embed latency. No audio is persisted.
fn calibrate_speaker_hook(paths: &Paths) -> fono_net::web_settings::CalibrateSpeakerFn {
    let db = paths.speakers_db();
    let cache_dir = paths.cache_dir.clone();
    let config_path = paths.config_file();
    Arc::new(move |id, body| {
        let db = db.clone();
        let cache_dir = cache_dir.clone();
        let config_path = config_path.clone();
        Box::pin(async move {
            let clips_json = body
                .get("clips")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "body must include a \"clips\" array".to_string())?;
            if clips_json.is_empty() {
                return Err("need at least one held-out clip to calibrate".to_string());
            }
            let mut clips: Vec<Vec<f32>> = Vec::with_capacity(clips_json.len());
            for c in clips_json {
                let b64 = c
                    .get("audio_pcm16")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "each clip needs base64 \"audio_pcm16\"".to_string())?;
                let sr = u32::try_from(
                    c.get("sample_rate").and_then(serde_json::Value::as_u64).unwrap_or(16_000),
                )
                .map_err(|_| "invalid sample_rate".to_string())?;
                if sr != 16_000 {
                    return Err(format!(
                        "expected 16 kHz mono audio, got {sr} Hz — resample before upload"
                    ));
                }
                clips.push(decode_pcm16(b64)?);
            }
            run_calibration(&config_path, &cache_dir, &db, id, clips).await
        })
    })
}

/// Centroids of every enrolled speaker except `exclude_id`, used as extra
/// local impostors when calibrating (on top of the shipped cohort). Skips
/// speakers whose voice prints are unusable. Errors reading a row are ignored
/// so a single bad speaker never blocks calibration.
#[cfg(feature = "speaker-onnx")]
fn other_speaker_centroids(
    store: &fono_core::speakers::SpeakerStore,
    exclude_id: i64,
) -> Vec<Vec<f32>> {
    use fono_audio::speaker::centroid;
    let mut out: Vec<Vec<f32>> = Vec::new();
    if let Ok(list) = store.list_speakers() {
        for s in list {
            if s.id == exclude_id {
                continue;
            }
            if let Ok(us) = store.utterances(s.id) {
                let c = centroid(&us.into_iter().map(|u| u.embedding).collect::<Vec<_>>());
                if !c.is_empty() {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Result of embedding the held-out calibration clips off the async runtime:
/// the per-clip embeddings, their per-embed latencies (ms), and the cohort
/// recovered from the engine for scoring. Named to keep the `spawn_blocking`
/// return type simple (clippy `type_complexity`).
#[cfg(feature = "speaker-onnx")]
struct CalibEmbedOut {
    embeddings: Vec<Vec<f32>>,
    latencies_ms: Vec<f32>,
    cohort: fono_audio::speaker::Cohort,
}

/// Embed the held-out clips with the configured model, build the target's
/// centroid from its enrolled voice prints, score the genuine clips against it
/// and the shipped impostor cohort (plus any other enrolled speakers) against
/// it, then persist and return the calibration. Feature-gated: without
/// `speaker-onnx` the engine is not compiled in and calibration reports that
/// cleanly.
#[cfg(feature = "speaker-onnx")]
pub(crate) async fn run_calibration(
    config_path: &std::path::Path,
    cache_dir: &std::path::Path,
    db: &std::path::Path,
    id: i64,
    clips: Vec<Vec<f32>>,
) -> std::result::Result<serde_json::Value, String> {
    use fono_audio::speaker::{
        self, calibrate, centroid, cosine, engine::SpeakerEngine, latency_stats, Cohort,
        DEFAULT_AS_NORM_TOP_K, DEFAULT_TARGET_FAR,
    };
    use fono_core::speakers::{Calibration, SpeakerStore};

    // Gather the target centroid and any other-speaker centroids (extra local
    // impostors) from the store before any async model work.
    let store = SpeakerStore::open(db).map_err(|e| format!("open speakers db: {e}"))?;
    let target = store.utterances(id).map_err(|e| format!("load utterances: {e}"))?;
    if target.is_empty() {
        return Err("enroll at least one voice sample before calibrating".to_string());
    }
    let target_embs: Vec<Vec<f32>> = target.into_iter().map(|u| u.embedding).collect();
    let target_centroid = centroid(&target_embs);
    if target_centroid.is_empty() {
        return Err("enrolled voice prints are unusable (dimension mismatch)".to_string());
    }
    let other_centroids = other_speaker_centroids(&store, id);

    // Resolve + load the model and cohort, then embed the held-out clips off
    // the async runtime, timing each embed.
    let cfg = Config::load(config_path).map_err(|e| format!("load config: {e}"))?;
    let model_name = cfg.speaker.model.clone();
    let resolved = speaker::fetch_model(&model_name, cache_dir, None)
        .await
        .map_err(|e| format!("fetch speaker model '{model_name}': {e:#}"))?;
    let cohort = resolved
        .cohort
        .as_deref()
        .map_or_else(Cohort::default, |path| load_cohort(path).unwrap_or_default());

    let (test_embs, latencies_ms, cohort) =
        tokio::task::spawn_blocking(move || -> std::result::Result<CalibEmbedOut, String> {
            let mut engine = SpeakerEngine::load(&resolved.graph, cohort)
                .map_err(|e| format!("load speaker engine: {e:#}"))?;
            let mut embs = Vec::with_capacity(clips.len());
            let mut lat = Vec::with_capacity(clips.len());
            for pcm in &clips {
                let t0 = std::time::Instant::now();
                let emb =
                    engine.embed(pcm).map_err(|e| format!("embed calibration clip: {e:#}"))?;
                lat.push(t0.elapsed().as_secs_f32() * 1000.0);
                if let Some(e) = emb {
                    embs.push(e);
                }
            }
            // Recover the cohort for scoring (the engine owns it).
            let cohort = engine.cohort().clone();
            Ok(CalibEmbedOut { embeddings: embs, latencies_ms: lat, cohort })
        })
        .await
        .map_err(|e| format!("calibration embed task join: {e}"))
        .and_then(|r| r)
        .map(|o| (o.embeddings, o.latencies_ms, o.cohort))?;
    if test_embs.is_empty() {
        return Err("every held-out clip was too short to score (need ~1 s each)".to_string());
    }

    // Genuine: each held-out clip vs the target centroid (AS-Norm).
    let top_k = DEFAULT_AS_NORM_TOP_K;
    let genuine: Vec<f32> = test_embs
        .iter()
        .map(|t| cohort.as_norm(&target_centroid, t, cosine(&target_centroid, t), top_k))
        .collect();
    // Impostor: the shipped cohort's members, plus any other enrolled speakers.
    let mut impostor = cohort.impostor_scores(&target_centroid, top_k);
    for o in &other_centroids {
        impostor.push(cohort.as_norm(&target_centroid, o, cosine(&target_centroid, o), top_k));
    }

    let report = calibrate(&genuine, &impostor, DEFAULT_TARGET_FAR);
    // What `auto` enforces, so the page and `fono speaker test` show the same
    // strict cut-off a dictation is held to.
    let far_threshold = report.far_threshold.max(cohort.auto_threshold_floor());
    let latency = latency_stats(&latencies_ms);

    // Persist the genuine distribution for `threshold = "auto"` resolution.
    store
        .set_calibration(
            id,
            Some(Calibration {
                genuine_mean: report.genuine_mean,
                genuine_std: report.genuine_std,
                trials: i64::try_from(report.genuine_trials).unwrap_or(i64::MAX),
            }),
        )
        .map_err(|e| format!("save calibration: {e}"))?;

    info!(
        "web settings: calibrated speaker id {id} ({} genuine, {} impostor trials, EER {:.3})",
        report.genuine_trials, report.impostor_trials, report.eer
    );

    Ok(serde_json::json!({
        "ok": true,
        "cohort_size": cohort.len(),
        "genuine": { "scores": genuine, "mean": report.genuine_mean, "std": report.genuine_std, "trials": report.genuine_trials },
        "impostor": { "scores": impostor, "mean": report.impostor_mean, "std": report.impostor_std, "trials": report.impostor_trials },
        "eer": report.eer,
        "eer_threshold": report.eer_threshold,
        "target_far": report.target_far,
        "far_threshold": far_threshold,
        "latency_ms": { "count": latency.count, "mean": latency.mean_ms, "p50": latency.p50_ms, "p95": latency.p95_ms },
    }))
}

/// Fallback when speaker verification is not compiled in.
#[cfg(not(feature = "speaker-onnx"))]
#[allow(clippy::unused_async)]
pub(crate) async fn run_calibration(
    _config_path: &std::path::Path,
    _cache_dir: &std::path::Path,
    _db: &std::path::Path,
    _id: i64,
    _clips: Vec<Vec<f32>>,
) -> std::result::Result<serde_json::Value, String> {
    Err("this build was compiled without speaker verification (speaker-onnx)".to_string())
}

/// Decode a base64 little-endian `i16` mono PCM payload into `f32` samples in
/// `[-1, 1)`. A trailing odd byte is ignored.
fn decode_pcm16(b64: &str) -> std::result::Result<Vec<f32>, String> {
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("decode audio: {e}"))?;
    if raw.len() < 2 {
        return Err("audio payload is empty".to_string());
    }
    Ok(raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
        .collect())
}

/// Cosine of a freshly-embedded clip against the centroid of the speaker's
/// prior enrollment embeddings. `None` when there are no prior utterances of a
/// matching width (the first sample has nothing to compare against). Used to
/// surface "this sample matches your profile" and flag odd captures.
fn speaker_self_match(new: &[f32], prior: &[fono_core::speakers::Utterance]) -> Option<f32> {
    if prior.is_empty() || new.is_empty() {
        return None;
    }
    let dim = new.len();
    let mut sum = vec![0.0f32; dim];
    let mut n = 0.0f32;
    for u in prior {
        if u.embedding.len() == dim {
            for (s, x) in sum.iter_mut().zip(u.embedding.iter()) {
                *s += x;
            }
            n += 1.0;
        }
    }
    if n == 0.0 {
        return None;
    }
    for s in &mut sum {
        *s /= n;
    }
    Some(fono_audio::speaker::cosine(new, &sum))
}

/// Turn captured enrollment PCM into a stored-ready voice print using the
/// configured speaker model. Requires 16 kHz mono input (the browser resamples
/// before upload). Feature-gated: without `speaker-onnx` the engine is not
/// compiled in and enrollment reports that cleanly.
#[cfg(feature = "speaker-onnx")]
async fn embed_enrollment_pcm(
    config_path: &std::path::Path,
    cache_dir: &std::path::Path,
    pcm: Vec<f32>,
    sample_rate: u32,
) -> std::result::Result<Vec<f32>, String> {
    use fono_audio::speaker::{self, engine::SpeakerEngine, Cohort};

    if sample_rate != 16_000 {
        return Err(format!(
            "expected 16 kHz mono audio, got {sample_rate} Hz — resample before upload"
        ));
    }
    let cfg = Config::load(config_path).map_err(|e| format!("load config: {e}"))?;
    let model_name = cfg.speaker.model.clone();

    let resolved = speaker::fetch_model(&model_name, cache_dir, None)
        .await
        .map_err(|e| format!("fetch speaker model '{model_name}': {e:#}"))?;

    // Load the cohort sidecar when hosted; otherwise score-time AS-Norm
    // degrades to plain cosine and enrollment only length-normalises.
    let cohort = resolved
        .cohort
        .as_deref()
        .map_or_else(Cohort::default, |path| load_cohort(path).unwrap_or_default());

    // The ort session load + embed are CPU-bound: run off the async runtime.
    // The ReDimNet2 graph takes raw waveform and runs its mel front-end
    // internally, so we hand it the PCM directly.
    tokio::task::spawn_blocking(move || {
        let mut engine = SpeakerEngine::load(&resolved.graph, cohort)
            .map_err(|e| format!("load speaker engine: {e:#}"))?;
        engine
            .embed(&pcm)
            .map_err(|e| format!("embed voice sample: {e:#}"))?
            .ok_or_else(|| "audio too short to enroll (need ~1 s of speech)".to_string())
    })
    .await
    .map_err(|e| format!("embed task join: {e}"))?
}

/// Load an AS-Norm impostor cohort from a `<name>.cohort.bin` sidecar: a flat
/// little-endian `f32` matrix prefixed by a `u32` row count and `u32` embedding
/// dim. Returns an empty cohort on any malformation (AS-Norm then degrades to
/// plain cosine rather than failing enrollment).
#[cfg(feature = "speaker-onnx")]
pub(crate) fn load_cohort(path: &std::path::Path) -> Option<fono_audio::speaker::Cohort> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 8 {
        return None;
    }
    let rows = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let dim = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let body = &bytes[8..];
    if dim == 0 || body.len() < rows * dim * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut row = Vec::with_capacity(dim);
        for c in 0..dim {
            let off = (r * dim + c) * 4;
            row.push(f32::from_le_bytes(body[off..off + 4].try_into().ok()?));
        }
        out.push(row);
    }
    Some(fono_audio::speaker::Cohort::from_raw(&out))
}

/// Fallback when speaker verification is not compiled in.
#[cfg(not(feature = "speaker-onnx"))]
#[allow(clippy::unused_async)]
async fn embed_enrollment_pcm(
    _config_path: &std::path::Path,
    _cache_dir: &std::path::Path,
    _pcm: Vec<f32>,
    _sample_rate: u32,
) -> std::result::Result<Vec<f32>, String> {
    Err("this build was compiled without speaker verification (speaker-onnx)".to_string())
}

/// Process-lived, lazily-loaded speaker-embedding engine shared with the
/// dictation pipeline. Loading the ONNX graph is the expensive part, so it is
/// done once on the first verified dictation and reused thereafter (the inner
/// `std::sync::Mutex` serialises the `&mut self` embed call across concurrent
/// dictations; the outer async `Mutex` guards lazy initialisation).
#[cfg(feature = "speaker-onnx")]
pub(crate) type SpeakerEngineCache =
    Arc<Mutex<Option<Arc<std::sync::Mutex<fono_audio::speaker::engine::SpeakerEngine>>>>>;

/// A per-dictation handle that attaches a verified speaker name to a
/// transcript. Cheap to build (clones an `Arc` + a couple of paths); the heavy
/// engine lives behind the shared [`SpeakerEngineCache`]. Present in every
/// build — without the `speaker-onnx` feature it carries no state and
/// [`Self::verify`] is a no-op returning `None`.
pub(crate) struct SpeakerVerify {
    #[cfg(feature = "speaker-onnx")]
    engine: SpeakerEngineCache,
    #[cfg(feature = "speaker-onnx")]
    cache_dir: std::path::PathBuf,
    #[cfg(feature = "speaker-onnx")]
    speakers_db: std::path::PathBuf,
    #[cfg(feature = "speaker-onnx")]
    model: String,
    #[cfg(feature = "speaker-onnx")]
    threshold: fono_core::config::SpeakerThreshold,
    #[cfg(feature = "speaker-onnx")]
    min_speech_secs: f32,
}

impl SpeakerVerify {
    /// Build a verify handle from the shared engine cache and the resolved
    /// per-user paths + `[speaker]` config. Only called when
    /// `config.speaker.enabled` is true and a `Paths` root exists.
    #[cfg(feature = "speaker-onnx")]
    pub(crate) fn new(engine: SpeakerEngineCache, paths: &Paths, config: &Config) -> Self {
        Self {
            engine,
            cache_dir: paths.cache_dir.clone(),
            speakers_db: paths.speakers_db(),
            model: config.speaker.model.clone(),
            threshold: config.speaker.threshold,
            min_speech_secs: config.speaker.min_speech_secs,
        }
    }

    /// Embed `pcm` (16 kHz mono) and return the enrolled speaker whose AS-Norm
    /// score cleared the decision threshold, or `None` when nobody matched, no
    /// speaker is enrolled, the capture holds less than
    /// `[speaker].min_speech_secs` of speech, or the engine is unavailable.
    /// The speech is measured here, so every caller is held to the same
    /// minimum whatever silence its buffer carries. **Only the name is
    /// ever returned — the biometric embedding never leaves this function.**
    /// The embed runs off the async runtime so it composes under
    /// `tokio::join!` with the STT call.
    #[cfg(feature = "speaker-onnx")]
    pub(crate) async fn verify(&self, pcm: &[f32], sample_rate: u32) -> Option<String> {
        use fono_audio::speaker::{
            self, centroid, cosine, resolve_auto_threshold, Cohort, DEFAULT_AS_NORM_TOP_K,
            DEFAULT_TARGET_FAR,
        };
        use fono_core::config::SpeakerThreshold;
        use fono_core::speakers::SpeakerStore;

        struct Cand {
            name: String,
            centroid: Vec<f32>,
            calibration: Option<(f32, f32)>,
        }

        if sample_rate != speaker::SAMPLE_RATE {
            warn!("speaker verify: expected {} Hz, got {sample_rate} Hz", speaker::SAMPLE_RATE);
            return None;
        }
        // Too little speech makes a poor voice print, and a capture with
        // none at all still produces one.
        let speech = fono_audio::speech_secs(pcm, sample_rate);
        if speech < self.min_speech_secs {
            info!(
                "speaker verify: {speech:.1} s of speech, under the {:.1} s minimum; not tagged",
                self.min_speech_secs
            );
            return None;
        }

        // Enrolled speakers → per-speaker centroid + calibration. Metadata and
        // embeddings only; a small local sqlite read.
        let store = match SpeakerStore::open(&self.speakers_db) {
            Ok(s) => s,
            Err(e) => {
                warn!("speaker verify: open speakers db: {e}");
                return None;
            }
        };
        let views = store.list_speakers().ok()?;
        let mut cands = Vec::new();
        for v in &views {
            let embs: Vec<Vec<f32>> =
                store.utterances(v.id).ok()?.into_iter().map(|u| u.embedding).collect();
            let c = centroid(&embs);
            if c.is_empty() {
                continue;
            }
            cands.push(Cand {
                name: v.name.clone(),
                centroid: c,
                calibration: v.calibration.map(|cal| (cal.genuine_mean, cal.genuine_std)),
            });
        }
        if cands.is_empty() {
            return None;
        }

        // Embed the test utterance off the async runtime, recovering the
        // cohort the engine owns (for AS-Norm scoring).
        let engine = self.ensure_engine().await?;
        let pcm_owned = pcm.to_vec();
        let embedded = tokio::task::spawn_blocking(move || -> Option<(Vec<f32>, Cohort)> {
            let mut guard = engine.lock().ok()?;
            let emb = guard.embed(&pcm_owned).ok()??;
            Some((emb, guard.cohort().clone()))
        })
        .await
        .ok()?;
        let (test, cohort) = embedded?;

        // Score every enrolled speaker; keep the best.
        let top_k = DEFAULT_AS_NORM_TOP_K;
        let mut best: Option<(&Cand, f32)> = None;
        for c in &cands {
            let raw = cosine(&c.centroid, &test);
            let score = cohort.as_norm(&c.centroid, &test, raw, top_k);
            if best.is_none_or(|(_, b)| score > b) {
                best = Some((c, score));
            }
        }
        let (best_c, score) = best?;

        // Resolve the operating point: a pinned float, or the auto point from
        // this speaker's calibration + the cohort's impostor distribution,
        // never below the floor measured on real strangers and noise.
        let threshold = match self.threshold {
            SpeakerThreshold::Fixed(f) => f,
            SpeakerThreshold::Auto => {
                let impostor = cohort.impostor_scores(&best_c.centroid, top_k);
                resolve_auto_threshold(best_c.calibration, &impostor, DEFAULT_TARGET_FAR)
                    .max(cohort.auto_threshold_floor())
            }
        };
        let matched = score >= threshold;
        info!(
            "speaker verify: best='{}' score={score:.3} threshold={threshold:.3} \
             matched={matched} speech={speech:.1}s",
            best_c.name
        );
        matched.then(|| best_c.name.clone())
    }

    /// No-op verification when the build lacks the `speaker-onnx` feature.
    #[cfg(not(feature = "speaker-onnx"))]
    #[allow(clippy::unused_async)]
    pub(crate) async fn verify(&self, _pcm: &[f32], _sample_rate: u32) -> Option<String> {
        None
    }

    /// Return the cached engine, loading it (fetch model + cohort, build the
    /// ONNX session off the runtime) on first use. `None` on any load failure,
    /// so a broken model degrades to un-tagged dictation rather than breaking
    /// the pipeline.
    #[cfg(feature = "speaker-onnx")]
    async fn ensure_engine(
        &self,
    ) -> Option<Arc<std::sync::Mutex<fono_audio::speaker::engine::SpeakerEngine>>> {
        use fono_audio::speaker::{self, engine::SpeakerEngine, Cohort};
        let mut guard = self.engine.lock().await;
        if let Some(e) = guard.as_ref() {
            return Some(Arc::clone(e));
        }
        let resolved = match speaker::fetch_model(&self.model, &self.cache_dir, None).await {
            Ok(r) => r,
            Err(e) => {
                warn!("speaker verify: fetch model '{}': {e:#}", self.model);
                return None;
            }
        };
        let cohort = resolved
            .cohort
            .as_deref()
            .map_or_else(Cohort::default, |p| load_cohort(p).unwrap_or_default());
        let graph = resolved.graph.clone();
        let loaded =
            tokio::task::spawn_blocking(move || SpeakerEngine::load(&graph, cohort)).await.ok()?;
        let engine = match loaded {
            Ok(e) => e,
            Err(e) => {
                warn!("speaker verify: load engine: {e:#}");
                return None;
            }
        };
        let arc = Arc::new(std::sync::Mutex::new(engine));
        *guard = Some(Arc::clone(&arc));
        drop(guard);
        Some(arc)
    }
}

/// Capability tags advertised over mDNS for the LLM service. Both wire
/// formats ride the one listener, so both are advertised.
fn llm_caps() -> Vec<String> {
    vec!["openai".to_string(), "ollama".to_string()]
}

/// Register the mDNS `_ollama._tcp` advert for the LLM server. Mirrors
/// [`spawn_wyoming_advert`]; returns the handle plus the short hostname
/// used to seed the local registry entry.
fn spawn_llm_advert(
    daemon: &mdns_sd::ServiceDaemon,
    config: &Config,
) -> Option<(fono_net::discovery::advertiser::AdvertiserHandle, String)> {
    let cfg = &config.server.llm;
    let Some(host) = hostname() else {
        warn!("mdns: cannot determine hostname; skipping LLM advertise");
        return None;
    };
    let instance = if config.network.instance_name.is_empty() {
        format!("fono-{host}")
    } else {
        config.network.instance_name.clone()
    };
    let mdns_host = format!("{host}.local");
    let spec = fono_net::discovery::advertiser::AdvertiseSpec {
        kind: fono_net::discovery::PeerKind::Ollama,
        instance_name: instance,
        hostname: mdns_host,
        port: cfg.port,
        addresses: vec![],
        proto: "ollama/1".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        caps: llm_caps(),
        model: Some(llm_model_name(config)),
        auth_required: cfg.auth,
        path: None,
    };
    let advertiser = fono_net::discovery::Advertiser::new(daemon.clone());
    match advertiser.register(spec) {
        Ok(h) => {
            info!("mDNS advertising _ollama._tcp on port {} as {}", cfg.port, h.fullname());
            Some((h, host))
        }
        Err(e) => {
            warn!("mdns llm advertise failed: {e:#}");
            None
        }
    }
}

/// Build the [`fono_net::discovery::DiscoveredPeer`] for the
/// locally-running LLM service so `fono discover` shows it immediately.
/// Mirrors [`local_wyoming_peer`].
fn local_llm_peer(
    config: &Config,
    short_host: &str,
    fullname: &str,
) -> fono_net::discovery::DiscoveredPeer {
    use fono_net::discovery::{DiscoveredPeer, PeerKind, OLLAMA_SERVICE_TYPE};
    use std::time::Instant;
    let hostname = format!("{short_host}.local.");
    let name = fullname
        .strip_suffix(OLLAMA_SERVICE_TYPE)
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or(fullname)
        .to_string();
    DiscoveredPeer {
        kind: PeerKind::Ollama,
        device_id: None,
        fullname: fullname.to_string(),
        name,
        hostname,
        address: None,
        port: config.server.llm.port,
        proto: "ollama/1".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        caps: llm_caps(),
        model: Some(llm_model_name(config)),
        auth_required: config.server.llm.auth,
        path: None,
        last_seen: Instant::now(),
    }
}

/// Live discovery runtime: shared registry, browser, and (optional)
/// advertisers. Held by the daemon for its lifetime so the goodbye
/// packets fire when it exits.
struct DiscoveryRuntime {
    registry: fono_net::discovery::Registry,
    /// The shared mDNS service daemon, cloned into [`WyomingControl`] so
    /// the Wyoming advert can be (un)registered live on a tray toggle.
    daemon: Option<mdns_sd::ServiceDaemon>,
    _browser: Option<fono_net::discovery::browser::BrowserHandle>,
}

/// Spawn the always-on mDNS browser. The Wyoming advertiser is *not*
/// started here — it is owned by [`WyomingControl`] alongside the LAN
/// listener so both can be toggled live from the tray. All failure
/// paths log and continue — discovery is a convenience layer, not a
/// hard dependency.
async fn spawn_discovery_if_enabled() -> Option<DiscoveryRuntime> {
    let daemon = match mdns_sd::ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            warn!("mdns: ServiceDaemon::new() failed; LAN discovery disabled: {e:#}");
            return None;
        }
    };
    fono_net::discovery::skip_unreachable_interfaces(&daemon);

    let registry = fono_net::discovery::Registry::new();
    let browser = {
        let b = fono_net::discovery::Browser::new(daemon.clone(), registry.clone());
        // Fono-native discovery is reserved for the future WebSocket protocol;
        // until that server is implemented, only browse Wyoming to avoid
        // duplicate mDNS query churn and duplicate verbose logs.
        match b.start(&[
            fono_net::discovery::PeerKind::Wyoming,
            fono_net::discovery::PeerKind::Cast,
            fono_net::discovery::PeerKind::Esphome,
        ]) {
            Ok(handle) => {
                info!("mDNS browser started");
                Some(handle)
            }
            Err(e) => {
                warn!("mdns browser failed to start: {e:#}");
                None
            }
        }
    };

    Some(DiscoveryRuntime { registry, daemon: Some(daemon), _browser: browser })
}

/// Capability tags advertised over mDNS for the Wyoming service.
/// `stt` is always served; `tts` is added whenever a `[tts]` backend is
/// configured, and `wake` is added whenever this build can do wake
/// detection (a fetchable default model always exists), exactly mirroring
/// how STT/TTS are advertised. Home Assistant discovers this daemon as an
/// STT / TTS / wake provider as appropriate. The served wake detector is
/// local (audio stays on the machine); the opt-in client direction
/// (`[wakeword].wyoming` with a uri) is unrelated and never advertised.
fn wyoming_caps(config: &Config) -> Vec<String> {
    let mut caps = vec!["stt".to_string()];
    if config.tts.backend != fono_core::config::TtsBackend::None {
        caps.push("tts".to_string());
    }
    if crate::wake::detection_available() {
        caps.push("wake".to_string());
    }
    caps
}

fn spawn_wyoming_advert(
    daemon: &mdns_sd::ServiceDaemon,
    config: &Config,
) -> Option<(fono_net::discovery::advertiser::AdvertiserHandle, String)> {
    let cfg = &config.server.wyoming;
    let Some(host) = hostname() else {
        warn!("mdns: cannot determine hostname; skipping advertise");
        return None;
    };
    let instance = if config.network.instance_name.is_empty() {
        format!("fono-{host}")
    } else {
        config.network.instance_name.clone()
    };
    // mDNS hostnames must be in the `<name>.local.` form (RFC 6762 §19).
    // `hostname()` returns the bare short name (e.g. "nimblex"); append
    // ".local" so `ensure_trailing_dot` in the advertiser produces the
    // correct "nimblex.local." FQDN.
    let mdns_host = format!("{host}.local");
    let spec = fono_net::discovery::advertiser::AdvertiseSpec {
        kind: fono_net::discovery::PeerKind::Wyoming,
        instance_name: instance,
        hostname: mdns_host,
        port: cfg.port,
        addresses: vec![],
        proto: "wyoming/1".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        caps: wyoming_caps(config),
        model: Some(config.stt.local.model.clone()),
        auth_required: !cfg.auth_token_ref.is_empty(),
        path: None,
    };
    let advertiser = fono_net::discovery::Advertiser::new(daemon.clone());
    match advertiser.register(spec) {
        Ok(h) => {
            info!("mDNS advertising _wyoming._tcp on port {} as {}", cfg.port, h.fullname());
            Some((h, host))
        }
        Err(e) => {
            warn!("mdns wyoming advertise failed: {e:#}");
            None
        }
    }
}

/// Build a [`fono_net::discovery::DiscoveredPeer`] representing the
/// locally-running Wyoming service. Used to seed the registry at startup
/// so that `fono discover` shows the local peer without waiting for the
/// mDNS probing phase + multicast-loopback round-trip.
fn local_wyoming_peer(
    config: &Config,
    short_host: &str,
    fullname: &str,
) -> fono_net::discovery::DiscoveredPeer {
    use fono_net::discovery::{DiscoveredPeer, PeerKind, WYOMING_SERVICE_TYPE};
    use std::time::Instant;
    let hostname = format!("{short_host}.local.");
    // Strip the service-type suffix to get the friendly instance name.
    let name = fullname
        .strip_suffix(WYOMING_SERVICE_TYPE)
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or(fullname)
        .to_string();
    DiscoveredPeer {
        kind: PeerKind::Wyoming,
        device_id: None,
        fullname: fullname.to_string(),
        name,
        hostname,
        address: None,
        port: config.server.wyoming.port,
        proto: "wyoming/1".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        caps: wyoming_caps(config),
        model: Some(config.stt.local.model.clone()),
        auth_required: !config.server.wyoming.auth_token_ref.is_empty(),
        path: None,
        last_seen: Instant::now(),
    }
}

/// The single-label host name used in mDNS records, e.g. `nimblex` for
/// a system named `nimblex.example.com`.
fn hostname() -> Option<String> {
    let host = fono_core::onboarding::system_host_name()?;
    let short = fono_core::onboarding::short_host_name(&host);
    (!short.is_empty()).then(|| short.to_string())
}

/// Convert a `fono_net::discovery::Registry` snapshot into the
/// IPC-friendly representation.
fn snapshot_discovered(registry: &fono_net::discovery::Registry) -> Vec<fono_ipc::DiscoveredPeer> {
    let now = std::time::Instant::now();
    registry
        .snapshot()
        .into_iter()
        .map(|p| fono_ipc::DiscoveredPeer {
            kind: p.kind.label().into(),
            device_id: p.device_id,
            fullname: p.fullname,
            name: p.name,
            hostname: p.hostname.trim_end_matches('.').to_string(),
            address: p.address.map(|a| a.to_string()),
            port: p.port,
            proto: p.proto,
            version: p.version,
            caps: p.caps,
            model: p.model,
            auth_required: p.auth_required,
            path: p.path,
            age_secs: now.saturating_duration_since(p.last_seen).as_secs(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIGTERM must wake the daemon's accept loop instead of killing the
    /// process, or `systemctl stop` and logout skip the clean exit. The test
    /// process survives the signal only because the handler is installed.
    #[cfg(unix)]
    #[tokio::test]
    async fn sigterm_is_caught_and_wakes_the_loop() {
        let mut sigterm = TerminateSignal::install().unwrap();
        let status = std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        tokio::time::timeout(std::time::Duration::from_secs(5), sigterm.recv())
            .await
            .expect("SIGTERM did not reach the handler");
    }

    /// End-to-end against a real MCP server: discover, classify, store, and
    /// prove the user's choice survives a second pass. Exercises the glue the
    /// unit tests cannot — config lookup, secret lookup, and reconcile —
    /// which is where a wiring mistake would actually hide.
    ///
    /// Set `FONO_TEST_MCP_URL` and, if the server wants one,
    /// `FONO_TEST_MCP_TOKEN`.
    #[tokio::test]
    #[ignore = "needs a reachable MCP server"]
    async fn discovers_and_remembers_against_a_real_server() {
        let Ok(url) = std::env::var("FONO_TEST_MCP_URL") else { return };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            state_dir: root.join("state"),
        };
        for d in [&paths.config_dir, &paths.data_dir, &paths.cache_dir, &paths.state_dir] {
            std::fs::create_dir_all(d).unwrap();
        }

        let mut cfg = Config::default();
        cfg.assistant.tools.enabled = true;
        cfg.assistant.tools.mcp = vec![fono_core::config::McpClientServer {
            name: "home".into(),
            url,
            auth_token_ref: "HOMEASSISTANT_TOKEN".into(),
        }];
        cfg.save(&paths.config_file()).unwrap();
        if let Ok(tok) = std::env::var("FONO_TEST_MCP_TOKEN") {
            let mut s = Secrets::default();
            s.insert("HOMEASSISTANT_TOKEN", &tok);
            s.save(&paths.secrets_file()).unwrap();
        }

        let (list, set_enabled, discover, _edit) = tool_catalog_hooks(&paths, None);

        // Probe mode first: a server can be tried before it is saved, and a
        // probe must never leave anything behind. This is the "Test" button.
        let probe = discover(Some(serde_json::json!({
            "name": "unsaved",
            "url": std::env::var("FONO_TEST_MCP_URL").unwrap(),
            "auth_token_ref": "HOMEASSISTANT_TOKEN",
        })))
        .await
        .expect("probe failed");
        assert_eq!(probe["probe"], true);
        assert!(probe["count"].as_u64().unwrap() > 0);
        assert!(
            list().unwrap()["tools"].as_array().unwrap().is_empty(),
            "probe wrote to the store"
        );

        let summary = discover(None).await.expect("discovery failed");
        eprintln!("{}", serde_json::to_string_pretty(&summary).unwrap());

        let listed = list().expect("list failed");
        let tools = listed["tools"].as_array().unwrap();
        assert!(!tools.is_empty(), "nothing was stored");
        let find = |n: &str| {
            tools
                .iter()
                .find(|t| t["name"] == n)
                .unwrap_or_else(|| panic!("{n} not stored"))
                .clone()
        };

        // Everything arrives switched on — the user deselects, never selects.
        assert!(tools.iter().all(|t| t["enabled"] == true));
        assert!(tools.iter().all(|t| t["available"] == true));

        // Turning a light on is provable by re-reading the house.
        let on = find("HassTurnOn");
        assert_eq!(on["verify_class"], "post_condition");
        assert_eq!(on["readback_tool"], "GetLiveContext");

        // Deselect one, discover again: the choice must survive a pass that
        // re-reports the tool as present and unchanged.
        set_enabled("home", "HassTurnOn", false).unwrap();
        discover(None).await.expect("second discovery failed");
        let listed = list().unwrap();
        let on = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "HassTurnOn")
            .unwrap()
            .clone();
        assert_eq!(on["enabled"], false, "rediscovery re-enabled a tool the user switched off");
        assert_eq!(on["available"], true);
    }

    #[test]
    fn prettify_wake_phrase_title_cases_underscored_ids() {
        assert_eq!(prettify_wake_phrase("hey_jarvis"), "Hey Jarvis");
        assert_eq!(prettify_wake_phrase("hey_fono"), "Hey Fono");
        assert_eq!(prettify_wake_phrase("alexa"), "Alexa");
        assert_eq!(prettify_wake_phrase("hey_mycroft"), "Hey Mycroft");
        assert_eq!(prettify_wake_phrase(""), "");
    }

    #[test]
    fn wyoming_caps_stt_only_by_default() {
        // STT is always advertised; TTS only with a backend; wake only when
        // this build can do detection. Filter the capability-gated wake cap so
        // the assertion holds for both slim and wake-enabled builds.
        let cfg = Config::default();
        let caps: Vec<String> = wyoming_caps(&cfg).into_iter().filter(|c| c != "wake").collect();
        assert_eq!(caps, vec!["stt".to_string()]);
    }

    #[test]
    fn wyoming_caps_adds_tts_when_backend_configured() {
        let mut cfg = Config::default();
        cfg.tts.backend = fono_core::config::TtsBackend::OpenAI;
        let caps: Vec<String> = wyoming_caps(&cfg).into_iter().filter(|c| c != "wake").collect();
        assert_eq!(caps, vec!["stt".to_string(), "tts".to_string()]);
    }

    #[test]
    fn wyoming_caps_advertises_wake_by_capability_not_config() {
        // Wake is now served automatically (like STT/TTS), gated purely on the
        // build capability — not on any `[wakeword]` config switch. The cap is
        // present exactly when this binary can do wake detection.
        let cfg = Config::default();
        let caps = wyoming_caps(&cfg);
        assert!(caps.contains(&"stt".to_string()), "stt is always advertised");
        assert_eq!(
            caps.contains(&"wake".to_string()),
            crate::wake::detection_available(),
            "wake cap iff the binary can do wake detection"
        );
    }

    /// Slim build: translation never fires regardless of config.
    #[cfg(not(feature = "interactive"))]
    #[test]
    fn translate_passthrough_when_feature_off() {
        let mut cfg = Config::default();
        cfg.overlay.style = fono_core::config::WaveformStyle::Transcript;
        let live = cfg.live_preview();
        assert_eq!(
            translate_for_live_preview(HotkeyAction::HoldPressed, live),
            HotkeyAction::HoldPressed
        );
        assert_eq!(
            translate_for_live_preview(HotkeyAction::TogglePressed, live),
            HotkeyAction::TogglePressed
        );
    }

    /// `interactive` feature on, Transcript style picked, and an
    /// orchestrator is present → Hold/Toggle become their `Live*`
    /// variants. Cancel and processing actions pass through.
    #[cfg(feature = "interactive")]
    #[test]
    fn translate_hold_toggle_to_live_when_enabled() {
        let mut cfg = Config::default();
        cfg.overlay.style = fono_core::config::WaveformStyle::Transcript;
        let live = cfg.live_preview();
        assert_eq!(
            translate_for_live_preview(HotkeyAction::HoldPressed, live),
            HotkeyAction::LiveHoldPressed
        );
        assert_eq!(
            translate_for_live_preview(HotkeyAction::HoldReleased, live),
            HotkeyAction::LiveHoldReleased
        );
        assert_eq!(
            translate_for_live_preview(HotkeyAction::TogglePressed, live),
            HotkeyAction::LiveTogglePressed
        );
        // Cancel / Processing variants always pass through.
        assert_eq!(
            translate_for_live_preview(HotkeyAction::CancelPressed, live),
            HotkeyAction::CancelPressed
        );
        assert_eq!(
            translate_for_live_preview(HotkeyAction::ProcessingDone, live),
            HotkeyAction::ProcessingDone
        );
        assert_eq!(
            translate_for_live_preview(HotkeyAction::ProcessingStarted, live),
            HotkeyAction::ProcessingStarted
        );
    }

    /// Non-Transcript style → no translation even with the feature on.
    #[cfg(feature = "interactive")]
    #[test]
    fn translate_passthrough_when_disabled() {
        let cfg = Config::default(); // overlay.style defaults to Fft (not Transcript)
        assert_eq!(
            translate_for_live_preview(HotkeyAction::HoldPressed, cfg.live_preview()),
            HotkeyAction::HoldPressed
        );
    }

    /// Degraded mode (no orchestrator) → translation is suppressed
    /// because the FSM's `LiveDictating` state has no driver.
    #[cfg(feature = "interactive")]
    #[test]
    fn translate_passthrough_in_degraded_mode() {
        let mut cfg = Config::default();
        cfg.overlay.style = fono_core::config::WaveformStyle::Transcript;
        // Degraded mode = no orchestrator, so the runtime caller
        // passes `false` regardless of the config value.
        let _ = cfg.live_preview();
        assert_eq!(
            translate_for_live_preview(HotkeyAction::HoldPressed, false),
            HotkeyAction::HoldPressed
        );
    }

    /// `local_wyoming_peer` produces a properly-formed `DiscoveredPeer`:
    /// hostname gets a `.local.` suffix, fullname is preserved, friendly
    /// name strips the service-type tail, and port/model come from config.
    #[test]
    fn local_wyoming_peer_fields() {
        let mut cfg = Config::default();
        cfg.server.wyoming.port = 10300;
        cfg.stt.local.model = "small".into();
        let fullname = "fono-nimblex._wyoming._tcp.local.";
        let peer = local_wyoming_peer(&cfg, "nimblex", fullname);
        assert_eq!(peer.hostname, "nimblex.local.");
        assert_eq!(peer.name, "fono-nimblex");
        assert_eq!(peer.fullname, fullname);
        assert_eq!(peer.port, 10300);
        assert_eq!(peer.model.as_deref(), Some("small"));
        assert_eq!(peer.proto, "wyoming/1");
        assert!(!peer.auth_required);
    }

    /// The settings page gets the voices for the user's languages first,
    /// then the any-language ones, then the rest.
    #[test]
    fn voices_for_the_users_languages_come_first() {
        use fono_core::voice_catalog::VoiceCatalog;
        let catalog = VoiceCatalog::load(None, "deepgram");
        let langs = ["en-GB".to_string(), "ro".to_string()];
        let body = voices_json("deepgram", &catalog, &langs, &crate::voice_list::Refresh::BuiltIn);
        let voices = body["voices"].as_array().unwrap();
        assert_eq!(voices.len(), catalog.voices.len());
        let mine = |v: &serde_json::Value| {
            let l = v["languages"][0].as_str().unwrap().to_string();
            l == "en" || l == "ro"
        };
        let first_other = voices.iter().position(|v| !mine(v)).unwrap();
        assert!(voices[..first_other].iter().any(|v| v["id"] == "flux-ioana-ro"));
        assert!(voices[first_other..].iter().all(|v| !mine(v)), "no stragglers after the group");
        assert_eq!(body["problem"], "");
        let body = voices_json("deepgram", &catalog, &langs, &crate::voice_list::Refresh::NoKey);
        assert!(body["problem"].as_str().unwrap().contains("API key"));
    }

    /// The LLM advert reports what the server enforces: a key is needed
    /// whenever `[server.llm] auth` is on.
    #[test]
    fn llm_peer_reports_inbound_key_auth() {
        let mut cfg = Config::default();
        cfg.server.llm.auth = true;
        assert!(local_llm_peer(&cfg, "box", "fono-box._ollama._tcp.local.").auth_required);
        cfg.server.llm.auth = false;
        assert!(!local_llm_peer(&cfg, "box", "fono-box._ollama._tcp.local.").auth_required);
    }

    #[test]
    fn speech_voice_from_generic_clients_must_exist_at_the_provider() {
        use fono_core::config::TtsBackend;
        let v = |s: &str| Some(s.to_string());
        // OpenAI's voice reaches OpenAI, but not Groq or a local engine.
        assert_eq!(speech_request_voice("tts-1", v("alloy"), &TtsBackend::OpenAI), v("alloy"));
        assert_eq!(speech_request_voice("tts-1", v("alloy"), &TtsBackend::Groq), None);
        assert_eq!(speech_request_voice("", v("alloy"), &TtsBackend::Local), None);
        // Naming the provider passes any voice through, custom IDs included.
        assert_eq!(
            speech_request_voice("cartesia", v("a0e99841-438c"), &TtsBackend::Cartesia),
            v("a0e99841-438c")
        );
    }

    #[test]
    fn tray_wyoming_peers_filter_local_fullname() {
        use fono_net::discovery::{DiscoveredPeer, PeerKind, Registry};
        use std::time::Instant;

        fn peer(fullname: &str, host: &str) -> DiscoveredPeer {
            DiscoveredPeer {
                kind: PeerKind::Wyoming,
                device_id: None,
                fullname: fullname.into(),
                name: fullname
                    .strip_suffix(fono_net::discovery::WYOMING_SERVICE_TYPE)
                    .and_then(|s| s.strip_suffix('.'))
                    .unwrap_or(fullname)
                    .into(),
                hostname: format!("{host}.local."),
                address: None,
                port: 10300,
                proto: "wyoming/1".into(),
                version: "test".into(),
                caps: vec!["stt".into()],
                model: Some("small".into()),
                auth_required: false,
                path: None,
                last_seen: Instant::now(),
            }
        }

        let registry = Registry::new();
        registry.upsert(peer("fono-nimblex._wyoming._tcp.local.", "nimblex"));
        registry.upsert(peer("fono-ai._wyoming._tcp.local.", "ai"));

        let peers = discovered_wyoming_peers_for_tray(
            Some(&registry),
            Some("fono-nimblex._wyoming._tcp.local."),
        );

        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].fullname, "fono-ai._wyoming._tcp.local.");
    }

    #[test]
    fn mcp_activity_nested_start_end_holds_processing() {
        let tray = Tray::for_tests();
        // Pretend the tray was painting Recording (e.g. an F7 dictation
        // already running) when the MCP activity starts.
        tray.set_state(TrayState::Recording);
        let state = std::sync::Mutex::new((0u32, TrayState::Idle));

        // Outer start: snapshot Recording, flip to Processing.
        handle_mcp_activity_start(&state, Some(&tray), McpPhase::Listening, None);
        assert_eq!(tray.state(), TrayState::Processing);
        assert_eq!(state.lock().unwrap().0, 1);
        assert_eq!(state.lock().unwrap().1, TrayState::Recording);

        // Nested start: depth bumps, tray stays amber, baseline unchanged.
        handle_mcp_activity_start(&state, Some(&tray), McpPhase::Speaking, None);
        assert_eq!(tray.state(), TrayState::Processing);
        assert_eq!(state.lock().unwrap().0, 2);
        assert_eq!(state.lock().unwrap().1, TrayState::Recording);

        // Inner end: depth drops to 1, tray stays amber.
        handle_mcp_activity_end(&state, Some(&tray), None);
        assert_eq!(tray.state(), TrayState::Processing);
        assert_eq!(state.lock().unwrap().0, 1);

        // Outer end: depth hits 0, tray restores to the original baseline.
        handle_mcp_activity_end(&state, Some(&tray), None);
        assert_eq!(tray.state(), TrayState::Recording);
        assert_eq!(state.lock().unwrap().0, 0);
    }

    #[test]
    fn mcp_activity_restore_skipped_when_other_writer_owns_tray() {
        let tray = Tray::for_tests();
        let state = std::sync::Mutex::new((0u32, TrayState::Idle));

        handle_mcp_activity_start(&state, Some(&tray), McpPhase::Listening, None);
        assert_eq!(tray.state(), TrayState::Processing);

        // Simulate another writer (FSM event consumer) taking over the
        // tray while the MCP span is still active.
        tray.set_state(TrayState::Recording);

        handle_mcp_activity_end(&state, Some(&tray), None);
        // Tray must stay where the other writer left it — last-writer-wins.
        assert_eq!(tray.state(), TrayState::Recording);
        assert_eq!(state.lock().unwrap().0, 0);
    }

    #[test]
    fn mcp_activity_idle_to_amber_to_idle() {
        let tray = Tray::for_tests();
        let state = std::sync::Mutex::new((0u32, TrayState::Idle));

        assert_eq!(tray.state(), TrayState::Idle);
        handle_mcp_activity_start(&state, Some(&tray), McpPhase::Confirming, None);
        assert_eq!(tray.state(), TrayState::Processing);
        handle_mcp_activity_end(&state, Some(&tray), None);
        assert_eq!(tray.state(), TrayState::Idle);
    }

    #[test]
    fn mcp_activity_unmatched_end_is_ignored() {
        let tray = Tray::for_tests();
        tray.set_state(TrayState::Recording);
        let state = std::sync::Mutex::new((0u32, TrayState::Idle));
        // No prior Start — End must be a no-op (don't touch the tray,
        // don't underflow the counter).
        handle_mcp_activity_end(&state, Some(&tray), None);
        assert_eq!(tray.state(), TrayState::Recording);
        assert_eq!(state.lock().unwrap().0, 0);
    }

    /// A bare short hostname (e.g. "kitchen") gets ".local" appended so
    /// that the mDNS SRV record carries a valid `<name>.local.` FQDN.
    /// An already-qualified name (e.g. "kitchen.local") is left alone.
    #[test]
    fn mdns_host_qualification() {
        // bare → qualified
        let bare = "kitchen";
        let qualified = if bare.contains('.') { bare.to_string() } else { format!("{bare}.local") };
        assert_eq!(qualified, "kitchen.local");

        // already qualified → unchanged
        let already = "kitchen.local";
        let still_qualified =
            if already.contains('.') { already.to_string() } else { format!("{already}.local") };
        assert_eq!(still_qualified, "kitchen.local");
    }
}
