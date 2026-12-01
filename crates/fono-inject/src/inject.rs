// SPDX-License-Identifier: GPL-3.0-only
//! Text injection backends.

use std::process::{Command, Stdio};

use anyhow::{anyhow, Result};
use tracing::{debug, warn};

/// Chosen backend for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Injector {
    #[cfg(feature = "enigo-backend")]
    Enigo,
    Wtype,
    Ydotool,
    /// `xdotool type --delay 0 -- <text>` subprocess (X11 / XWayland).
    /// Independent of the `enigo-backend` feature (no libxdo C dep).
    Xdotool,
    /// Pure-Rust XTEST per-character typing. Synthesises each character
    /// of the dictation as `KeyPress`/`KeyRelease` events, remapping a
    /// spare keycode on the fly for characters not present in the active
    /// layout. **No clipboard involvement** — works regardless of
    /// clipboard-manager state or whether the user has disabled clipboard
    /// synchronisation. Universal X11 fallback. Compiled when the
    /// `x11-paste` feature is on (default).
    #[cfg(feature = "x11-paste")]
    XtestType,
    /// No working injection available — caller should fall back to clipboard.
    None,
}

impl Injector {
    /// Pick the best available injector for the current session.
    pub fn detect() -> Self {
        // Forced override via env. This is honoured first because it's
        // both a debug knob and the channel through which fono's
        // config (`[inject].backend`) propagates to this crate.
        if let Ok(forced) = std::env::var("FONO_INJECT_BACKEND") {
            return match forced.to_ascii_lowercase().as_str() {
                "xdotool" => Self::Xdotool,
                "wtype" => Self::Wtype,
                "ydotool" => Self::Ydotool,
                #[cfg(feature = "enigo-backend")]
                "enigo" => Self::Enigo,
                #[cfg(feature = "x11-paste")]
                "xtest" | "xtesttype" | "type" => Self::XtestType,
                // "clipboard" is a first-class alias of "none": both
                // route to clipboard fallback. Kept distinct from
                // "none" in user-visible UX (config + `fono use inject`)
                // so the intent reads naturally.
                "clipboard" | "none" => Self::None,
                "auto" => Self::detect_auto(),
                _ => Self::None,
            };
        }
        Self::detect_auto()
    }

    /// Auto-selection logic (the previous body of `detect()` minus
    /// the env-override branch), with a GNOME-Wayland clipboard-first
    /// default. GNOME-Wayland's `Allow input emulation` permission
    /// dialog is alarming for first-time users (it looks like a remote-
    /// access prompt), so the safe default on that session is to never
    /// synthesize keystrokes — dictations land on the clipboard and the
    /// user pastes with Ctrl+V. Power users opt in via
    /// `fono use inject xdotool`. Every other session (KDE-Wayland,
    /// wlroots, X11) keeps the previous behaviour.
    ///
    /// macOS: enigo (CGEvent) is the only keystroke backend — the
    /// Linux display-server probes and subprocess tools carry no
    /// signal there — so auto-detect short-circuits to it (clipboard
    /// fallback when the feature is off). CGEvent posting requires the
    /// Accessibility permission (TCC); denial degrades to the
    /// clipboard fallback in [`type_text_with_outcome`].
    ///
    /// Windows and other OSes: enigo is likewise
    /// the only keystroke backend (Win32 `SendInput`), so the same
    /// short-circuit applies — the Linux display-server cascade is
    /// never compiled there.
    fn detect_auto() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::detect_auto_linux_desktop()
        }
        #[cfg(not(target_os = "linux"))]
        {
            #[cfg(feature = "enigo-backend")]
            {
                Self::Enigo
            }
            #[cfg(not(feature = "enigo-backend"))]
            {
                Self::None
            }
        }
    }

    /// Linux display-server auto-detection (the historical
    /// `detect_auto` body). Not compiled elsewhere — none of the
    /// probed environment variables or subprocess tools exist there.
    #[cfg(target_os = "linux")]
    fn detect_auto_linux_desktop() -> Self {
        let wayland = std::env::var("XDG_SESSION_TYPE").map(|v| v == "wayland").unwrap_or(false)
            || std::env::var("WAYLAND_DISPLAY").is_ok();

        if wayland && is_gnome_wayland_session() {
            // Clipboard-first: caller falls through to `copy_to_clipboard`.
            return Self::None;
        }

        if !wayland {
            #[cfg(feature = "enigo-backend")]
            {
                return Self::Enigo;
            }
            #[cfg(not(feature = "enigo-backend"))]
            if which("xdotool").is_some() {
                return Self::Xdotool;
            }
        }

        // wtype only works on compositors that implement
        // zwp_virtual_keyboard_manager_v1 (KWin, wlroots). On
        // GNOME-Wayland (Mutter) the protocol is absent and wtype
        // exits 0 silently while typing nothing. Probe the registry
        // before selecting it; on unsupported compositors fall through
        // to ydotool / xdotool / clipboard-paste.
        if which("wtype").is_some() && crate::wayland_probe::compositor_supports_virtual_keyboard()
        {
            return Self::Wtype;
        }
        if which("ydotool").is_some() {
            return Self::Ydotool;
        }
        // XWayland fallback for Wayland sessions where wtype isn't routed
        // (e.g. KWin/KDE Wayland). xdotool can still type into XWayland apps.
        if which("xdotool").is_some() {
            return Self::Xdotool;
        }
        // Pure-Rust XTEST per-character typing. Universal X11 fallback —
        // works on any X11 session even without xdotool/wtype/enigo
        // installed, and does not depend on the clipboard so it cannot
        // accidentally paste a stale clipboard entry.
        #[cfg(feature = "x11-paste")]
        if !wayland && crate::xtest_type::xtest_type_available() {
            return Self::XtestType;
        }
        #[cfg(feature = "enigo-backend")]
        {
            // Last resort: enigo can sometimes work via libei.
            Self::Enigo
        }
        #[cfg(not(feature = "enigo-backend"))]
        {
            let _ = wayland;
            Self::None
        }
    }

    pub fn inject(self, text: &str) -> Result<()> {
        match self {
            #[cfg(feature = "enigo-backend")]
            Self::Enigo => inject_enigo(text),
            Self::Wtype => inject_subprocess("wtype", &[text]),
            Self::Ydotool => inject_subprocess("ydotool", &["type", text]),
            Self::Xdotool => inject_subprocess("xdotool", &["type", "--delay", "0", "--", text]),
            #[cfg(feature = "x11-paste")]
            Self::XtestType => crate::xtest_type::type_via_xtest(text),
            Self::None => Err(anyhow!("{NO_BACKEND_HINT}")),
        }
    }
}

/// Platform-appropriate "no injection backend" guidance. The Linux text
/// names the X11/Wayland tools; on macOS the only knobs are the
/// Accessibility grant (for enigo/CGEvent) and the clipboard.
const NO_BACKEND_HINT: &str = if cfg!(target_os = "macos") {
    "no text-injection backend available; grant fono the Accessibility \
     permission in System Settings → Privacy & Security → Accessibility \
     (dictations fall back to the clipboard — paste with Cmd+V)"
} else {
    "no text-injection backend available; on X11 set DISPLAY so the built-in \
     xtest-type backend can connect, or install wtype/ydotool/xdotool, \
     or enable the enigo-backend feature"
};

/// Returns true iff the current session is GNOME on Wayland (Mutter).
/// Used to gate the clipboard-first default in [`Injector::detect_auto`].
/// Matches the same desktop tokens as `crates/fono/src/install.rs` so
/// the installer's session-aware package recommendation and the
/// runtime injector default stay in sync.
#[cfg(target_os = "linux")]
fn is_gnome_wayland_session() -> bool {
    let cur = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    let sess = std::env::var("XDG_SESSION_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    let needle = |s: &str| cur.split(':').any(|p| p == s) || sess == s;
    needle("gnome") || needle("ubuntu") || needle("ubuntu:gnome")
}

/// Convenience: detect and inject in one call. When no key-injection
/// backend is available, falls back to copying the text to the system
/// clipboard so the user can paste it manually with Ctrl+V (rather
/// than silently dropping the dictation). Returns the *outcome* so the
/// caller can surface an appropriate notification.
pub fn type_text(text: &str) -> Result<()> {
    match type_text_with_outcome(text)? {
        InjectOutcome::Typed(_) | InjectOutcome::Pasted(_) => Ok(()),
        InjectOutcome::Clipboard(tool) => {
            warn!(
                "no key-injection backend worked; copied to clipboard via {tool} \
                 — press Ctrl+V to paste"
            );
            Ok(())
        }
    }
}

/// True when `text` contains anything beyond ASCII.
///
/// Synthetic X11 keysyms (what `xdotool type` and the XTEST backend send) do
/// not survive Chromium/Electron input handling or an active IME: the
/// characters arrive garbled while the clipboard route is exact. Non-ASCII
/// text therefore takes the clipboard path by default — see
/// [`paste_via_clipboard`].
#[must_use]
pub fn needs_clipboard_paste(text: &str) -> bool {
    !text.is_ascii()
}

/// Paste shortcut to send after placing text on the clipboard. Terminals
/// bind plain Ctrl+V to something else (literal input, scrollback), so they
/// get Ctrl+Shift+V.
#[must_use]
pub fn paste_shortcut(is_terminal: bool) -> &'static str {
    if is_terminal {
        "ctrl+shift+v"
    } else {
        "ctrl+v"
    }
}

/// Whether the focused window is a terminal, per the built-in rules. Used only
/// to pick the paste shortcut; a failed probe means "not a terminal".
fn focus_is_terminal() -> bool {
    let Ok(focus) = crate::focus::detect_focus() else { return false };
    crate::classifier::ContextClassifier::classify(
        focus.window_class.as_deref(),
        focus.window_title.as_deref(),
    )
    .is_some_and(|profile| profile.is_terminal)
}

/// Left for the app to pick up the clipboard before the paste lands.
const PASTE_CLIPBOARD_SETTLE: std::time::Duration = std::time::Duration::from_millis(60);

/// Put `text` on the clipboard and send the paste shortcut, returning the
/// clipboard backend that worked. Errors only when neither the clipboard nor
/// the paste keypress can be issued (the caller then falls back to typing).
fn paste_via_clipboard(text: &str) -> Result<&'static str> {
    let tool = copy_to_clipboard(text)?;
    let shortcut = paste_shortcut(focus_is_terminal());
    std::thread::sleep(PASTE_CLIPBOARD_SETTLE);
    let status = std::process::Command::new("xdotool")
        .args(["key", "--clearmodifiers", shortcut])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| anyhow!("sending {shortcut} failed: {e}"))?;
    if !status.success() {
        return Err(anyhow!("`xdotool key {shortcut}` exited with {status}"));
    }
    Ok(tool)
}

/// Result of an injection attempt — either keys were typed via a
/// keyboard backend, or the text was placed on the clipboard as a
/// last-resort fallback. The orchestrator uses this to decide which
/// notification to show.
#[derive(Debug, Clone)]
pub enum InjectOutcome {
    /// Text was typed via the named backend (`"enigo"`, `"wtype"`, …).
    Typed(&'static str),
    /// Text was copied to the clipboard via the named tool
    /// (`"wl-copy"`, `"xclip"`, `"xsel"`). User must paste manually.
    Clipboard(&'static str),
    /// Text was placed on the clipboard and the paste shortcut was sent
    /// (non-ASCII text on an X11 host). Already in the target window.
    Pasted(&'static str),
}

/// Like [`type_text`] but tells the caller whether the text was typed
/// or merely copied to the clipboard. Always succeeds if at least one
/// of {key-injection, clipboard tool} works on the host; only fails
/// when neither path is available so fono can never silently lose a
/// dictation.
pub fn type_text_with_outcome(text: &str) -> Result<InjectOutcome> {
    let inj = Injector::detect();
    debug!("type_text via {inj:?}: {} bytes", text.len());
    // Non-ASCII through a real key backend garbles in Chromium/Electron and
    // under an IME; the clipboard route delivers the exact characters.
    // `FONO_INJECT_NON_ASCII=type` opts back into raw typing for debugging.
    let non_ascii_typing =
        std::env::var("FONO_INJECT_NON_ASCII").is_ok_and(|v| v.eq_ignore_ascii_case("type"));
    if !non_ascii_typing && needs_clipboard_paste(text) && inj.can_type_chars() {
        match paste_via_clipboard(text) {
            Ok(tool) => return Ok(InjectOutcome::Pasted(tool)),
            Err(e) => {
                warn!(
                    "clipboard paste for non-ASCII text failed ({e}); typing the \
                     characters instead — they may arrive garbled"
                );
            }
        }
    }
    match inj.inject(text) {
        Ok(()) => Ok(InjectOutcome::Typed(match inj {
            #[cfg(feature = "enigo-backend")]
            Injector::Enigo => "enigo",
            Injector::Wtype => "wtype",
            Injector::Ydotool => "ydotool",
            Injector::Xdotool => "xdotool",
            #[cfg(feature = "x11-paste")]
            Injector::XtestType => "xtest-type",
            Injector::None => "none",
        })),
        Err(key_err) => match copy_to_clipboard(text) {
            Ok(tool) => Ok(InjectOutcome::Clipboard(tool)),
            Err(clip_err) => Err(if cfg!(target_os = "macos") {
                anyhow!(
                    "key injection failed ({key_err}) and clipboard fallback \
                     failed ({clip_err})"
                )
            } else {
                anyhow!(
                    "key injection failed ({key_err}) and clipboard fallback \
                     failed ({clip_err}); on X11 ensure DISPLAY is exported so \
                     xtest-type can connect, or install wtype/ydotool/xclip/wl-clipboard \
                     or enable the enigo-backend feature"
                )
            }),
        },
    }
}

/// Best-effort clipboard copy. Prefers the in-process native backend
/// (`arboard`, which speaks `wl_data_control_manager_v1` /
/// `zwlr_data_control_manager_v1` on Wayland and XCB on X11) so the
/// user does not need `wl-clipboard` / `xclip` / `xsel` installed.
/// Falls back to subprocess probing only if the native handle cannot
/// be initialised (e.g. exotic compositor without data-control).
///
/// Returns the backend name that worked: `"arboard"` for native, or
/// the subprocess tool name (`"wl-copy"` etc.).
pub fn copy_to_clipboard(text: &str) -> Result<&'static str> {
    // First: native, no external dependencies, works on any modern
    // Wayland compositor and any X11 server.
    match copy_to_clipboard_native(text) {
        Ok(()) => {
            tracing::debug!(
                target: "fono::inject::clipboard",
                bytes = text.len(),
                "clipboard set via arboard (native)"
            );
            return Ok("arboard");
        }
        Err(e) => {
            tracing::debug!(
                target: "fono::inject::clipboard",
                error = %e,
                "native arboard clipboard failed; falling back to subprocess probe"
            );
        }
    }
    let outcomes = copy_to_clipboard_all(text);
    // Return the first tool/target pair that worked; otherwise concatenate errors.
    if let Some((t, target)) = outcomes.iter().find_map(|o| o.success.then_some((o.tool, o.target)))
    {
        // Log secondary successes so users on Wayland sessions with X11 clipboard
        // managers (e.g. clipit) see that the X clipboard was also populated.
        let extras: Vec<String> = outcomes
            .iter()
            .filter(|o| o.success && (o.tool != t || o.target != target))
            .map(|o| format!("{} [{}]", o.tool, o.target))
            .collect();
        if !extras.is_empty() {
            tracing::info!("clipboard: also wrote via {}", extras.join(", "));
        }
        return Ok(t);
    }
    let errs: Vec<String> =
        outcomes.into_iter().map(|o| format!("{}: {}", o.tool, o.detail)).collect();
    let diagnostics =
        if errs.is_empty() { "no clipboard tools installed".to_owned() } else { errs.join(" | ") };
    if cfg!(target_os = "macos") {
        Err(anyhow!(
            "no clipboard backend worked. The native (NSPasteboard via arboard) \
             backend failed and `pbcopy` did too. Diagnostics: [{diagnostics}]. \
             Both need a logged-in user session (the pasteboard daemon is \
             per-login) — over headless SSH the clipboard is unavailable."
        ))
    } else {
        Err(anyhow!(
            "no clipboard backend worked. The native (arboard) backend failed and \
             no fallback tool succeeded either. Diagnostics: [{diagnostics}]. \
             Native arboard requires either `wl_data_control_manager_v1` / \
             `zwlr_data_control_manager_v1` (Wayland) or a reachable X server. \
             If you must rely on a subprocess tool, install `wl-clipboard`, \
             `xclip`, or `xsel`."
        ))
    }
}

/// Native clipboard write via the in-process `arboard` crate.
///
/// We hold **one** `arboard::Clipboard` handle for the lifetime of the
/// process in a static `Mutex<Option<Clipboard>>`. This matters: on
/// X11, the clipboard contents are served by a worker thread inside
/// the `Clipboard` struct, and that thread exits when the handle is
/// dropped. The pre-existing code created a fresh `Clipboard` per
/// call and dropped it before returning, which released ownership of
/// the X `CLIPBOARD` selection within microseconds. Hosts *without* an
/// ICCCM clipboard manager (`CLIPBOARD_MANAGER` selection unowned —
/// i3/sway/dwm with no clipit/parcellite/klipper running) then lost
/// the dictation entirely, because no one else was around to take the
/// contents over via `SAVE_TARGETS`. Hosts *with* a manager logged a
/// `"Could not hand the clipboard contents over to the clipboard
/// manager. The request timed out."` warning from arboard's `Drop`,
/// and the manager's cached copy was racy too. The previous
/// `XtestType` backend needs clipboard contents to *persist* past the
/// `copy_to_clipboard` call.
///
/// Keeping a single handle alive sidesteps all of that: the worker
/// thread serves every `ConvertSelection` request the focused app
/// sends, for as long as fono runs, on every X server / Wayland
/// compositor that arboard supports. Worker re-creation on set-text
/// failure (e.g. X server restart) is automatic.
fn copy_to_clipboard_native(text: &str) -> Result<()> {
    with_native_clipboard(|cb| cb.set_text(text.to_owned()))
        .map_err(|e| anyhow!("arboard set_text failed: {e}"))
}

/// The clipboard's current text, or `None` when it holds no text or can't
/// be read. Reads through the same long-lived handle as
/// [`copy_to_clipboard_native`]. On Wayland a compositor without the
/// data-control protocol refuses reads from an unfocused client, so callers
/// must treat `None` as "unknown", not "empty".
#[must_use]
pub fn read_clipboard_text() -> Option<String> {
    with_native_clipboard(arboard::Clipboard::get_text).ok()
}

/// Run `op` on the process-wide `arboard` handle, creating it on first use
/// and dropping it after a failure so the next call reconnects cleanly
/// (e.g. after the X server restarts or the Wayland compositor reconnects).
fn with_native_clipboard<T>(
    op: impl FnOnce(&mut arboard::Clipboard) -> std::result::Result<T, arboard::Error>,
) -> Result<T> {
    use std::sync::{Mutex, OnceLock};
    static HANDLE: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    let slot = HANDLE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().map_err(|_| anyhow!("arboard mutex poisoned"))?;
    if guard.is_none() {
        *guard = Some(arboard::Clipboard::new().map_err(|e| anyhow!("arboard init failed: {e}"))?);
    }
    // Unwrap is safe: we just set it if it was None.
    let cb = guard.as_mut().expect("arboard handle just initialised");
    let result = op(cb);
    // "Nothing to read" is a normal state, not a broken connection.
    if matches!(result, Err(ref e) if !matches!(e, arboard::Error::ContentNotAvailable)) {
        *guard = None;
    }
    drop(guard);
    result.map_err(|e| match e {
        arboard::Error::ContentNotAvailable => anyhow!("clipboard holds no text"),
        e => anyhow!("{e}"),
    })
}

/// One attempt's result for diagnostic surfacing.
#[derive(Debug)]
pub struct ClipboardAttempt {
    pub tool: &'static str,
    /// Human-readable target ("clipboard", "primary", "wayland") so users
    /// can tell two attempts of the same tool apart in `fono test-inject`.
    pub target: &'static str,
    pub success: bool,
    pub detail: String,
}

/// Try every detected clipboard tool (wl-copy, xclip, xsel). Useful on
/// Wayland sessions where users run an X11-only clipboard manager (clipit)
/// alongside a Wayland-native one (Klipper) — writing to both ensures the
/// entry appears in whichever manager the user actually has.
///
/// Each attempt's stderr is captured and returned in `detail` so silent
/// failures (no DISPLAY, no WAYLAND_DISPLAY, missing protocol support) are
/// always visible in logs.
pub fn copy_to_clipboard_all(text: &str) -> Vec<ClipboardAttempt> {
    #![allow(clippy::too_many_lines)] // flat backend table; splitting hurts readability
    use std::io::Write;

    // Each tuple is (tool, args, target_label, requires_env). We write to
    // BOTH the Wayland and X11 clipboards (and CLIPBOARD + PRIMARY on X11)
    // so any clipboard manager (clipit, Klipper, parcellite, copyq) catches
    // the entry regardless of which selection it watches. An empty
    // requires_env means the tool needs no session environment (pbcopy
    // talks to the per-user pboard daemon, not a display server).
    let candidates: &[(&str, &[&str], &str, &str)] = if cfg!(target_os = "macos") {
        // pbcopy ships with macOS; NSPasteboard has a single general
        // pasteboard (no CLIPBOARD/PRIMARY split).
        &[("pbcopy", &[], "clipboard", "")]
    } else {
        &[
            ("wl-copy", &[], "wayland", "WAYLAND_DISPLAY"),
            ("xclip", &["-selection", "clipboard"], "clipboard", "DISPLAY"),
            ("xsel", &["--clipboard", "--input"], "clipboard", "DISPLAY"),
            ("xclip", &["-selection", "primary"], "primary", "DISPLAY"),
            ("xsel", &["--primary", "--input"], "primary", "DISPLAY"),
        ]
    };

    let mut out = Vec::new();
    let mut tools_seen = std::collections::HashSet::new();
    for (tool, args, target, env_required) in candidates {
        if which(tool).is_none() {
            // Only record once per tool to avoid duplicate "not installed" rows
            // when the same binary is tried with two arg sets.
            if tools_seen.insert(*tool) {
                out.push(ClipboardAttempt {
                    tool,
                    target: "-",
                    success: false,
                    detail: "not installed".into(),
                });
            }
            continue;
        }
        if !env_required.is_empty() && std::env::var(env_required).is_err() {
            out.push(ClipboardAttempt {
                tool,
                target,
                success: false,
                detail: format!("{env_required} not set in environment"),
            });
            continue;
        }
        tools_seen.insert(*tool);
        let mut child = match Command::new(tool)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                out.push(ClipboardAttempt {
                    tool,
                    target,
                    success: false,
                    detail: format!("spawn failed: {e}"),
                });
                continue;
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = stdin.write_all(text.as_bytes()) {
                let _ = child.kill();
                out.push(ClipboardAttempt {
                    tool,
                    target,
                    success: false,
                    detail: format!("write_all failed: {e}"),
                });
                continue;
            }
            drop(stdin); // close pipe so the tool sees EOF
        }
        let output = match child.wait_with_output() {
            Ok(o) => o,
            Err(e) => {
                out.push(ClipboardAttempt {
                    tool,
                    target,
                    success: false,
                    detail: format!("wait failed: {e}"),
                });
                continue;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if output.status.success() {
            out.push(ClipboardAttempt {
                tool,
                target,
                success: true,
                detail: if stderr.is_empty() {
                    "ok".into()
                } else {
                    format!("ok (stderr: {stderr})")
                },
            });
        } else {
            out.push(ClipboardAttempt {
                tool,
                target,
                success: false,
                detail: format!("exit {}: {stderr}", output.status),
            });
        }
    }
    out
}

/// Probe and warm the injection backend at daemon startup so the first
/// dictation doesn't pay the binary's cold page-cache cost. Returns the
/// detected backend's name. Latency plan task L5.
pub fn warm_backend() -> Result<&'static str> {
    let inj = Injector::detect();
    match inj {
        #[cfg(feature = "enigo-backend")]
        Injector::Enigo => {
            // Constructing Enigo touches the X server / libei state;
            // doing it once at startup cuts ~5–20 ms off first inject.
            use enigo::{Enigo, Settings};
            let _ = Enigo::new(&Settings::default())
                .map_err(|e| anyhow!("enigo prewarm failed: {e}"))?;
            Ok("enigo")
        }
        Injector::Wtype => {
            // `wtype --version` is a 1–2 ms exec that page-caches the
            // binary so the real inject doesn't pay the disk fault.
            let _ = Command::new("wtype")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .stdin(Stdio::null())
                .status();
            Ok("wtype")
        }
        Injector::Ydotool => {
            let _ = Command::new("ydotool")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .stdin(Stdio::null())
                .status();
            Ok("ydotool")
        }
        Injector::Xdotool => {
            let _ = Command::new("xdotool")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .stdin(Stdio::null())
                .status();
            Ok("xdotool")
        }
        #[cfg(feature = "x11-paste")]
        Injector::XtestType => {
            // Pre-warm the X connection so the first dictation doesn't
            // pay TCP/Unix-socket setup + XTEST QueryVersion roundtrip.
            let _ = crate::xtest_type::xtest_type_available();
            Ok("xtest-type")
        }
        Injector::None => Err(anyhow!("{NO_BACKEND_HINT}")),
    }
}

impl Injector {
    /// True when this backend sends synthetic characters (as opposed to
    /// leaving the text on the clipboard for the user).
    #[must_use]
    pub fn can_type_chars(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Run a typing tool and report whether it typed. A non-zero exit is an
/// error, never a success: `ydotool` without `ydotoold`, `xdotool` with an
/// unreachable `DISPLAY` and `wtype` without the virtual-keyboard protocol
/// all exit non-zero having typed nothing, and only an `Err` lets
/// [`type_text_with_outcome`] fall back to the clipboard. The tool's stderr
/// goes into the error because it names the cause.
fn inject_subprocess(cmd: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| anyhow!("spawning {cmd} failed: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stderr = stderr.trim();
    warn!("{cmd} exited with {}: {stderr}", out.status);
    if stderr.is_empty() {
        Err(anyhow!("{cmd} exited with {}", out.status))
    } else {
        Err(anyhow!("{cmd} exited with {}: {stderr}", out.status))
    }
}

#[cfg(feature = "enigo-backend")]
fn inject_enigo(text: &str) -> Result<()> {
    use enigo::{Enigo, Keyboard, Settings};
    let mut en = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("enigo init failed: {e}{}", a11y_hint()))?;
    en.text(text).map_err(|e| anyhow!("enigo text failed: {e}{}", a11y_hint()))?;
    Ok(())
}

/// Platform hint appended to enigo failures. On macOS the overwhelmingly
/// likely cause is a missing Accessibility grant (TCC) — CGEvent posting
/// is denied until the user approves fono. Empty on other targets.
#[cfg(feature = "enigo-backend")]
fn a11y_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "; grant fono the Accessibility permission in System Settings → \
         Privacy & Security → Accessibility, then retry (dictations fall \
         back to the clipboard until then — paste with Cmd+V)"
    } else {
        ""
    }
}

fn which(tool: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for p in std::env::split_paths(&path) {
        let c = p.join(tool);
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::{inject_subprocess, needs_clipboard_paste, paste_shortcut};

    /// Only non-ASCII text takes the clipboard route; ASCII keeps the
    /// (faster, clipboard-free) typing path everywhere.
    #[test]
    fn non_ascii_text_needs_clipboard_paste() {
        assert!(!needs_clipboard_paste("hello world"));
        assert!(!needs_clipboard_paste("punctuation, digits 123 - ok?"));
        assert!(needs_clipboard_paste("你好世界"));
        assert!(needs_clipboard_paste("hello 你好"));
        assert!(needs_clipboard_paste("café"));
        // A typographic dash counts as non-ASCII as well.
        assert!(needs_clipboard_paste("a — b"));
    }

    /// Terminals rebind plain Ctrl+V, so they get the shift variant.
    #[test]
    fn paste_shortcut_differs_for_terminals() {
        assert_eq!(paste_shortcut(false), "ctrl+v");
        assert_eq!(paste_shortcut(true), "ctrl+shift+v");
    }

    #[test]
    fn a_typing_tool_that_exits_zero_is_success() {
        assert!(inject_subprocess("sh", &["-c", "exit 0"]).is_ok());
    }

    /// A tool that starts and then fails must be an error, or the caller
    /// reports the dictation as typed and never copies it to the clipboard.
    #[test]
    fn a_typing_tool_that_exits_non_zero_is_an_error_carrying_its_stderr() {
        let err = inject_subprocess(
            "sh",
            &["-c", "echo 'failed to connect socket /tmp/.ydotool_socket' >&2; exit 1"],
        )
        .expect_err("non-zero exit must not report success");
        let msg = err.to_string();
        assert!(msg.contains("exit status: 1"), "{msg}");
        assert!(msg.contains("ydotool_socket"), "{msg}");
    }

    #[test]
    fn a_silent_failure_is_still_an_error() {
        let err = inject_subprocess("sh", &["-c", "exit 3"]).unwrap_err();
        assert!(err.to_string().contains("exit status: 3"), "{err}");
    }
}
