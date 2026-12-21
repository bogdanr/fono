// SPDX-License-Identifier: GPL-3.0-only
//! Screen-capture pipeline — tool-ladder probe and capture execution.
//!
//! `GrabberProbe::detect()` inspects the current session type and PATH and
//! returns a ranked list of available capture tools. `capture()` walks the
//! list and returns the first successful `CapturedImage`.

use std::fmt;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

// ── Public types ─────────────────────────────────────────────────────────────

/// Whether to capture automatically (focused window) or interactively
/// (user-selected region).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Automatic,
    Interactive,
}

/// Where the image came from.
#[derive(Debug, Clone)]
pub enum CaptureSource {
    /// Focused window (automatic mode).
    Window { wm_class: String, title: String },
    /// User-selected region or unspecified (interactive mode).
    Region,
}

/// A rectangle of the screen, in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The part of the screen an image shows, so a position in the image can be
/// found again on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureArea {
    /// One rectangle of the screen, in X11 root pixels: the focused window
    /// on X11, or the root window.
    Rect(ScreenRect),
    /// The whole screen, in whatever units the layer that draws on it uses.
    /// The xdg-desktop-portal's picture on Wayland (every monitor) and the
    /// main display on macOS. A position is kept as a fraction of the image
    /// and the drawing layer scales it to its own screen size, which is how
    /// a Retina picture twice the size of the screen in points lands right.
    Screen,
}

/// A successfully captured PNG image.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub png_bytes: Vec<u8>,
    pub source: CaptureSource,
    pub width: u32,
    pub height: u32,
    pub tool: String,
    /// The part of the screen the image shows, when that is known. `None`
    /// for a region the user drew and wherever a window's place cannot be
    /// asked for.
    pub area: Option<CaptureArea>,
}

/// Errors returned by the capture pipeline.
#[derive(Debug)]
pub enum CaptureError {
    /// User dismissed the region picker.
    Cancelled,
    /// The focused window is a private/sensitive application.
    PrivateWindow,
    /// No capture tool is installed / available.
    NoToolAvailable,
    /// A capture attempt timed out.
    Timeout,
    /// I/O error (spawning process, reading file, …).
    Io(std::io::Error),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "screen capture cancelled by user"),
            Self::PrivateWindow => {
                write!(f, "capture blocked: focused window is private/sensitive")
            }
            Self::NoToolAvailable => {
                write!(f, "no screen-capture tool available in PATH")
            }
            Self::Timeout => write!(f, "screen capture timed out"),
            Self::Io(e) => write!(f, "screen capture I/O error: {e}"),
        }
    }
}

impl std::error::Error for CaptureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io(e) = self {
            Some(e)
        } else {
            None
        }
    }
}

impl From<std::io::Error> for CaptureError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

// ── Private window classes (mirrors BUILTIN_RULES private_profile) ────────────

/// Window classes that trigger the privacy gate.  Any `wm_class` that
/// matches one of these (case-insensitive) makes `capture()` return
/// `Err(CaptureError::PrivateWindow)` without attempting capture.
const PRIVATE_WINDOW_CLASSES: &[&str] =
    &["keepassxc", "bitwarden", "1password", "gnome-keyring", "seahorse"];

/// Whether the focused window belongs to a password manager. What names it
/// differs by system: an X11 class (`keepassxc`), a Windows program
/// (`KeePassXC.exe`), a macOS bundle id (`com.bitwarden.desktop`). So the
/// name is matched whole, without `.exe`, and by each dotted part.
fn is_private_window(class: &str) -> bool {
    let lower = class.to_ascii_lowercase();
    let lower = lower.strip_suffix(".exe").unwrap_or(&lower);
    PRIVATE_WINDOW_CLASSES.contains(&lower)
        || lower.split('.').any(|part| PRIVATE_WINDOW_CLASSES.contains(&part))
}

// ── Session type ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionType {
    Wayland,
    X11,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    MacOs,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Windows,
}

// ── Rung kinds ────────────────────────────────────────────────────────────────

/// A single rung in the capture tool ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RungKind {
    /// xdg-desktop-portal Screenshot: the whole screen, or a region the user
    /// frames in the portal's own dialog.
    Portal,
    /// `screencapture -x -m FILE` — macOS, the main display.
    MacScreen,
    /// `screencapture -i -x FILE` — macOS interactive region picker.
    MacSelect,
    /// Windows: the foreground window copied off the screen with GDI and
    /// written as PNG by GDI+, both part of Windows.
    WinWindow,
    /// `scrot FILE` — X11 automatic, captures focused window.
    Scrot,
    /// `scrot -s FILE` — X11 interactive region picker.
    ScrotSelect,
    /// `maim --window <id> FILE` — X11 automatic via xdotool.
    MaimAuto,
    /// `maim -s FILE` — X11 interactive region picker.
    MaimSelect,
    /// `import -window root FILE` — ImageMagick X11.
    ImportAuto,
    /// `import -window root FILE` interactive (region via mouse click-drag).
    ImportSelect,
    /// `slurp` → `grim -g <region> FILE` — Wayland interactive.
    GrimSlurp,
    /// `spectacle -b -o FILE` — KDE automatic.
    SpectacleAuto,
    /// `spectacle -r -o FILE` — KDE interactive.
    SpectacleSelect,
    /// `gnome-screenshot -f FILE` — GNOME automatic.
    GnomeScreenshotAuto,
    /// `gnome-screenshot -a -f FILE` — GNOME interactive.
    GnomeScreenshotSelect,
}

impl RungKind {
    /// The primary binary that must be in PATH for this rung to be active.
    pub fn binary(&self) -> &'static str {
        match self {
            Self::Portal => "fono-portal-internal",
            Self::MacScreen | Self::MacSelect => "screencapture",
            Self::WinWindow => "fono-gdi-internal",
            Self::Scrot | Self::ScrotSelect => "scrot",
            Self::MaimAuto | Self::MaimSelect => "maim",
            Self::ImportAuto | Self::ImportSelect => "import",
            Self::GrimSlurp => "grim",
            Self::SpectacleAuto | Self::SpectacleSelect => "spectacle",
            Self::GnomeScreenshotAuto | Self::GnomeScreenshotSelect => "gnome-screenshot",
        }
    }

    /// Display name shown in `fono doctor`.
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Portal => "portal",
            Self::MacScreen => "screencapture",
            Self::MacSelect => "screencapture (select)",
            Self::WinWindow => "gdi",
            Self::Scrot => "scrot",
            Self::ScrotSelect => "scrot (select)",
            Self::MaimAuto => "maim",
            Self::MaimSelect => "maim (select)",
            Self::ImportAuto => "import",
            Self::ImportSelect => "import (select)",
            Self::GrimSlurp => "grim+slurp",
            Self::SpectacleAuto => "spectacle",
            Self::SpectacleSelect => "spectacle (select)",
            Self::GnomeScreenshotAuto => "gnome-screenshot",
            Self::GnomeScreenshotSelect => "gnome-screenshot (select)",
        }
    }

    /// Returns the tool name string for `CapturedImage.tool`.
    pub fn tool_name(&self) -> &'static str {
        self.binary()
    }
}

// ── Counter for unique temp-file names ───────────────────────────────────────

static CAPTURE_COUNTER: AtomicU32 = AtomicU32::new(0);

fn next_temp_path() -> std::path::PathBuf {
    let id = CAPTURE_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("fono-cap-{}-{id}.png", std::process::id()))
}

// ── GrabberProbe ─────────────────────────────────────────────────────────────

/// Detects available screen-capture tools and executes captures.
///
/// Constructed once per process via [`GrabberProbe::detect`]; cheap to clone
/// since it just holds two `Vec<RungKind>`s.
#[derive(Debug, Clone)]
pub struct GrabberProbe {
    session: SessionType,
    auto_rungs: Vec<RungKind>,
    select_rungs: Vec<RungKind>,
    /// Whether `DISPLAY` is set (enables XWayland import on Wayland).
    pub has_display: bool,
}

impl GrabberProbe {
    // ── Construction ──────────────────────────────────────────────────────

    /// Build a probe from explicit environment variable values.  Used for
    /// unit tests and for the real `detect()` implementation.
    ///
    /// `wayland` = value of `WAYLAND_DISPLAY`, `display` = value of `DISPLAY`.
    pub fn detect_from_env(
        wayland: Option<&std::ffi::OsStr>,
        display: Option<&std::ffi::OsStr>,
    ) -> Self {
        // Spectacle is a KDE-only tool; it hangs in non-KDE sessions because
        // it waits for KDE D-Bus services. Only include it when KDE_FULL_SESSION
        // is set (KDE Plasma) or XDG_CURRENT_DESKTOP contains "KDE".
        let in_kde_session = std::env::var_os("KDE_FULL_SESSION").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_CURRENT_DESKTOP")
                .is_ok_and(|d| d.to_ascii_uppercase().contains("KDE"));
        let has_display = display.is_some();

        if wayland.is_some() {
            // Wayland session.
            let mut auto_rungs = vec![RungKind::Portal];
            if has_display {
                auto_rungs.push(RungKind::ImportAuto);
            }
            if in_kde_session {
                auto_rungs.push(RungKind::SpectacleAuto);
            }
            auto_rungs.push(RungKind::GnomeScreenshotAuto);
            // Filter by PATH availability (Portal is always kept — deferred,
            // not missing).
            let auto_rungs = auto_rungs
                .into_iter()
                .filter(|r| *r == RungKind::Portal || which_binary(r.binary()))
                .collect();

            let mut select_rungs = Vec::new();
            // grim+slurp: include only when both are in PATH.
            if which_binary("grim") && which_binary("slurp") {
                select_rungs.push(RungKind::GrimSlurp);
            }
            select_rungs.push(RungKind::Portal);
            if has_display {
                select_rungs.push(RungKind::ImportSelect);
            }
            if in_kde_session {
                select_rungs.push(RungKind::SpectacleSelect);
            }
            select_rungs.push(RungKind::GnomeScreenshotSelect);
            let select_rungs = select_rungs
                .into_iter()
                .filter(|r| *r == RungKind::Portal || which_binary(r.binary()))
                .collect();

            Self { session: SessionType::Wayland, auto_rungs, select_rungs, has_display }
        } else if display.is_some() {
            // Pure X11 session.
            // spectacle (-b -a -n) captures the active window natively on X11
            // but only works in a KDE Plasma session (it hangs otherwise).
            let mut auto_rungs = vec![RungKind::Scrot, RungKind::MaimAuto, RungKind::ImportAuto];
            if in_kde_session {
                // Spectacle handles active window natively; insert before import.
                auto_rungs.insert(2, RungKind::SpectacleAuto);
            }
            auto_rungs.push(RungKind::GnomeScreenshotAuto);
            auto_rungs.retain(|r| which_binary(r.binary()));

            let mut select_rungs =
                vec![RungKind::ScrotSelect, RungKind::MaimSelect, RungKind::ImportSelect];
            if in_kde_session {
                select_rungs.insert(2, RungKind::SpectacleSelect);
            }
            select_rungs.push(RungKind::GnomeScreenshotSelect);
            select_rungs.retain(|r| which_binary(r.binary()));

            Self { session: SessionType::X11, auto_rungs, select_rungs, has_display: true }
        } else {
            // No graphical session.
            Self {
                session: SessionType::X11,
                auto_rungs: Vec::new(),
                select_rungs: Vec::new(),
                has_display: false,
            }
        }
    }

    /// Build a probe from the current process environment.
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        return Self {
            session: SessionType::MacOs,
            auto_rungs: vec![RungKind::MacScreen],
            select_rungs: vec![RungKind::MacSelect],
            has_display: true,
        };
        // No picker on Windows: the Snipping Tool hands its picture to the
        // clipboard, not to a caller.
        #[cfg(target_os = "windows")]
        return Self {
            session: SessionType::Windows,
            auto_rungs: vec![RungKind::WinWindow],
            select_rungs: Vec::new(),
            has_display: true,
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        Self::detect_from_env(
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
            std::env::var_os("DISPLAY").as_deref(),
        )
    }

    // ── Accessors for fono doctor ─────────────────────────────────────────

    pub fn auto_rungs(&self) -> &[RungKind] {
        &self.auto_rungs
    }

    pub fn select_rungs(&self) -> &[RungKind] {
        &self.select_rungs
    }

    pub fn session_label(&self) -> &'static str {
        match self.session {
            SessionType::Wayland => "Wayland",
            SessionType::X11 => "X11",
            SessionType::MacOs => "macOS",
            SessionType::Windows => "Windows",
        }
    }

    // ── Capture ───────────────────────────────────────────────────────────

    /// Capture a screenshot.
    ///
    /// `focused_wm_class` is the WM_CLASS of the currently-focused window,
    /// used for the privacy gate (automatic mode only) and for the
    /// `source` field of the returned [`CapturedImage`].  Pass `None`
    /// when focus information is unavailable.
    ///
    /// Returns the first successful `CapturedImage` from the tool ladder.
    pub fn capture(
        &self,
        mode: CaptureMode,
        focused_wm_class: Option<&str>,
    ) -> Result<CapturedImage, CaptureError> {
        // Privacy gate (automatic mode only).
        if mode == CaptureMode::Automatic && focused_wm_class.is_some_and(is_private_window) {
            return Err(CaptureError::PrivateWindow);
        }

        let rungs = match mode {
            CaptureMode::Automatic => &self.auto_rungs,
            CaptureMode::Interactive => &self.select_rungs,
        };

        if rungs.is_empty() {
            return Err(CaptureError::NoToolAvailable);
        }

        let mut last_err = CaptureError::NoToolAvailable;
        for &rung in rungs {
            // A tool that exits with an error on an automatic capture has
            // failed, not been cancelled: nobody was asked anything. macOS
            // `screencapture` without the Screen Recording permission does
            // exactly that ("could not create image from display").
            // The Windows rung knows the window it copied; the others are
            // asked afterwards (`x11_rect_of`).
            let mut copied = None;
            let tried = match rung {
                RungKind::WinWindow => windows_capture().map(|(bytes, rect)| {
                    copied = Some(rect);
                    bytes
                }),
                _ => invoke_rung(rung, mode),
            };
            let tried = match tried {
                Err(CaptureError::Cancelled) if mode == CaptureMode::Automatic => {
                    Err(CaptureError::Io(std::io::Error::other(format!(
                        "{} exited with an error",
                        rung.display_name()
                    ))))
                }
                other => other,
            };
            match tried {
                Ok(bytes) => {
                    // Build source context.
                    let source = match (mode, focused_wm_class) {
                        (CaptureMode::Automatic, Some(wm_class)) => CaptureSource::Window {
                            wm_class: wm_class.to_owned(),
                            title: String::new(),
                        },
                        _ => CaptureSource::Region,
                    };
                    let (width, height) = parse_png_dimensions(&bytes).unwrap_or((0, 0));
                    let area = match (mode, rung) {
                        (CaptureMode::Interactive, _) => None,
                        (_, RungKind::Portal | RungKind::MacScreen) => Some(CaptureArea::Screen),
                        (_, RungKind::WinWindow) => copied.map(CaptureArea::Rect),
                        _ => x11_rect_of(rung)
                            .filter(|r| same_shape(*r, width, height))
                            .map(CaptureArea::Rect),
                    };
                    return Ok(CapturedImage {
                        png_bytes: bytes,
                        source,
                        width,
                        height,
                        tool: rung.tool_name().to_string(),
                        area,
                    });
                }
                Err(CaptureError::Cancelled) => return Err(CaptureError::Cancelled),
                Err(CaptureError::PrivateWindow) => return Err(CaptureError::PrivateWindow),
                Err(e) => {
                    tracing::debug!(
                        target: "fono::screen_capture",
                        rung = rung.display_name(),
                        error = %e,
                        "rung failed, trying next",
                    );
                    last_err = e;
                }
            }
        }

        Err(last_err)
    }
}

// ── Tool invocation ───────────────────────────────────────────────────────────

/// Timeout for automatic captures (no user interaction needed).
const AUTO_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for interactive captures (user must interact with region picker).
const INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(30);

/// Invoke a single rung and return the raw PNG bytes.
///
/// Returns `Err(Cancelled)` when the user dismissed the picker (exit != 0,
/// output file absent or empty).
#[allow(clippy::too_many_lines)] // one arm per tool, each short
fn invoke_rung(rung: RungKind, mode: CaptureMode) -> Result<Vec<u8>, CaptureError> {
    if rung == RungKind::Portal {
        return portal_screenshot(mode);
    }

    let tmp = next_temp_path();
    let timeout = if mode == CaptureMode::Automatic { AUTO_TIMEOUT } else { INTERACTIVE_TIMEOUT };

    match rung {
        RungKind::Portal => unreachable!("handled above"),
        RungKind::WinWindow => unreachable!("handled by the caller"),

        // -x: no camera sound. -m: the main display only, the one the mark
        // layer draws on. -t png: the format the rest of the pipeline reads.
        RungKind::MacScreen => {
            run_with_timeout(
                Command::new("screencapture").args(["-x", "-m", "-t", "png"]).arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
        RungKind::MacSelect => {
            run_with_timeout(
                Command::new("screencapture").args(["-i", "-x", "-t", "png"]).arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }

        RungKind::Scrot => {
            // scrot -u: capture the focused/active window (without -u it grabs root).
            run_with_timeout(Command::new("scrot").arg("-u").arg(tmp.as_os_str()), timeout, &tmp)?;
        }
        RungKind::ScrotSelect => {
            run_with_timeout(Command::new("scrot").arg("-s").arg(tmp.as_os_str()), timeout, &tmp)?;
        }

        RungKind::MaimAuto => {
            // maim needs the X window id from xdotool.
            let wid =
                run_capture_stdout(Command::new("xdotool").arg("getactivewindow"), AUTO_TIMEOUT)?;
            let wid = String::from_utf8_lossy(&wid).trim().to_owned();
            if wid.is_empty() {
                return Err(CaptureError::Cancelled);
            }
            run_with_timeout(
                Command::new("maim").arg("--window").arg(&wid).arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
        RungKind::MaimSelect => {
            run_with_timeout(Command::new("maim").arg("-s").arg(tmp.as_os_str()), timeout, &tmp)?;
        }

        RungKind::ImportAuto => {
            // Prefer the active window over root: try xprop -root _NET_ACTIVE_WINDOW
            // (universally available on X11 without xdotool) to get the window id,
            // then pass it to import.  Fall back to root on any failure.
            let win_id = active_window_id_xprop();
            let target = win_id.as_deref().unwrap_or("root");
            run_with_timeout(
                Command::new("import").arg("-window").arg(target).arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
        RungKind::ImportSelect => {
            // `import FILE` (no -window) opens a crosshair for click-drag
            // region selection. A bare click selects a single window.
            run_with_timeout(Command::new("import").arg(tmp.as_os_str()), timeout, &tmp)?;
        }

        RungKind::GrimSlurp => {
            // slurp emits the selected region on stdout; grim reads it via -g.
            let region = run_capture_stdout(Command::new("slurp").arg("-d"), INTERACTIVE_TIMEOUT)?;
            let region = String::from_utf8_lossy(&region).trim().to_owned();
            if region.is_empty() {
                return Err(CaptureError::Cancelled);
            }
            run_with_timeout(
                Command::new("grim").arg("-g").arg(&region).arg(tmp.as_os_str()),
                AUTO_TIMEOUT,
                &tmp,
            )?;
        }

        RungKind::SpectacleAuto => {
            // -b background, -a active window, -n no desktop notification.
            run_with_timeout(
                Command::new("spectacle")
                    .arg("-b")
                    .arg("-a")
                    .arg("-n")
                    .arg("-o")
                    .arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
        RungKind::SpectacleSelect => {
            // -r rectangular region, -n no desktop notification.
            run_with_timeout(
                Command::new("spectacle").arg("-r").arg("-n").arg("-o").arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }

        RungKind::GnomeScreenshotAuto => {
            run_with_timeout(
                Command::new("gnome-screenshot").arg("-f").arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
        RungKind::GnomeScreenshotSelect => {
            run_with_timeout(
                Command::new("gnome-screenshot").arg("-a").arg("-f").arg(tmp.as_os_str()),
                timeout,
                &tmp,
            )?;
        }
    }

    read_and_build(&tmp)
}

/// How long the portal may take. Longer than a tool's: the first request
/// from Fono can put up a dialog asking the user to allow screenshots.
#[cfg(target_os = "linux")]
const PORTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Take a screenshot through xdg-desktop-portal and return its PNG bytes.
///
/// Runs on a thread of its own with a small runtime, so it works whether or
/// not the caller is inside a tokio runtime. The portal writes the picture
/// to a file and returns its URI; the file is read and removed, as the
/// external tools' files are.
#[cfg(target_os = "linux")]
fn portal_screenshot(mode: CaptureMode) -> Result<Vec<u8>, CaptureError> {
    use ashpd::desktop::screenshot::Screenshot;
    use ashpd::desktop::ResponseError;

    let interactive = mode == CaptureMode::Interactive;
    let worker = std::thread::Builder::new().name("fono-portal-shot".into()).spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let asked = async {
                let request = Screenshot::request().interactive(interactive).modal(false);
                request.send().await?.response().map(|shot| shot.uri().clone())
            };
            match tokio::time::timeout(PORTAL_TIMEOUT, asked).await {
                Err(_) => Err(CaptureError::Timeout),
                Ok(Err(ashpd::Error::Response(ResponseError::Cancelled))) => {
                    Err(CaptureError::Cancelled)
                }
                Ok(Err(e)) => {
                    tracing::debug!(target: "fono::screen_capture", "portal screenshot: {e}");
                    Err(CaptureError::NoToolAvailable)
                }
                Ok(Ok(uri)) => Ok(uri),
            }
        })
    })?;
    let uri = worker.join().map_err(|_| CaptureError::NoToolAvailable)??;
    let path = uri.to_file_path().map_err(|()| CaptureError::NoToolAvailable)?;
    read_and_build(&path)
}

#[cfg(not(target_os = "linux"))]
fn portal_screenshot(_mode: CaptureMode) -> Result<Vec<u8>, CaptureError> {
    Err(CaptureError::NoToolAvailable)
}

/// Copy the foreground window off the screen on Windows: its PNG and the
/// rectangle it covers, in physical pixels.
#[cfg(target_os = "windows")]
fn windows_capture() -> Result<(Vec<u8>, ScreenRect), CaptureError> {
    let tmp = next_temp_path();
    let rect = win::capture_foreground(&tmp)?;
    Ok((read_and_build(&tmp)?, rect))
}

#[cfg(not(target_os = "windows"))]
fn windows_capture() -> Result<(Vec<u8>, ScreenRect), CaptureError> {
    Err(CaptureError::NoToolAvailable)
}

/// GDI and GDI+ screen capture. Positions are physical pixels: the calling
/// thread is made per-monitor DPI aware for the duration, as the mark layer
/// is, so a window's rectangle, the copied pixels and a mark all agree on a
/// screen scaled to 150%.
#[cfg(target_os = "windows")]
mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, HALFTONE, HBITMAP, SRCCOPY,
    };
    use windows_sys::Win32::Graphics::GdiPlus::{
        GdipCreateBitmapFromHBITMAP, GdipDisposeImage, GdipSaveImageToFile, GdiplusStartup,
        GdiplusStartupInput, GpBitmap,
    };
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsIconic, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };

    use super::{CaptureError, ScreenRect};

    /// The longest side a picture is kept at; larger windows are reduced
    /// while being copied, as `magick` does for the other systems.
    const MAX_SIDE: i32 = 1920;

    /// GDI+'s PNG encoder.
    const PNG_ENCODER: GUID = GUID::from_u128(0x557c_f406_1a04_11d3_9a73_0000_f81e_f32e);

    /// Per-monitor DPI awareness for this thread until dropped.
    struct DpiAware(DPI_AWARENESS_CONTEXT);

    impl DpiAware {
        fn new() -> Self {
            // SAFETY: plain call; the previous context is restored on drop.
            Self(unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            })
        }
    }

    impl Drop for DpiAware {
        fn drop(&mut self) {
            if self.0 as isize != 0 {
                // SAFETY: restores the context this thread had before.
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    fn failed(what: &str) -> CaptureError {
        CaptureError::Io(std::io::Error::other(format!("{what} failed")))
    }

    /// Copy the foreground window, or the whole desktop when none has the
    /// focus, to a PNG at `path`.
    pub(super) fn capture_foreground(path: &Path) -> Result<ScreenRect, CaptureError> {
        let _dpi = DpiAware::new();
        let desktop = virtual_screen();
        let rect = foreground_rect().and_then(|r| clip(r, desktop)).unwrap_or(desktop);
        if rect.width == 0 || rect.height == 0 {
            return Err(failed("finding the screen"));
        }
        let bitmap = copy(rect)?;
        let saved = save_png(bitmap, path);
        // SAFETY: the bitmap is ours and no longer selected into a DC.
        unsafe { DeleteObject(bitmap) };
        saved.map(|()| rect)
    }

    fn virtual_screen() -> ScreenRect {
        // SAFETY: plain metric queries.
        let m = |i| unsafe { GetSystemMetrics(i) };
        ScreenRect {
            x: m(SM_XVIRTUALSCREEN),
            y: m(SM_YVIRTUALSCREEN),
            width: m(SM_CXVIRTUALSCREEN).max(0).unsigned_abs(),
            height: m(SM_CYVIRTUALSCREEN).max(0).unsigned_abs(),
        }
    }

    /// The foreground window's visible frame. DWM's bounds leave out the
    /// invisible resize border Windows 10 puts round every window.
    fn foreground_rect() -> Option<ScreenRect> {
        // SAFETY: plain calls; `r` outlives them and is the size passed.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() || IsIconic(hwnd) != 0 {
                return None;
            }
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let dwm = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                (&raw mut r).cast(),
                std::mem::size_of::<RECT>() as u32,
            );
            if dwm != 0 && GetWindowRect(hwnd, &raw mut r) == 0 {
                return None;
            }
            Some(ScreenRect {
                x: r.left,
                y: r.top,
                width: (r.right - r.left).max(0).unsigned_abs(),
                height: (r.bottom - r.top).max(0).unsigned_abs(),
            })
        }
    }

    /// The part of `r` on the desktop; `None` when it is off every screen.
    fn clip(r: ScreenRect, desktop: ScreenRect) -> Option<ScreenRect> {
        let right = |r: ScreenRect| r.x.saturating_add_unsigned(r.width);
        let bottom = |r: ScreenRect| r.y.saturating_add_unsigned(r.height);
        let (x0, y0) = (r.x.max(desktop.x), r.y.max(desktop.y));
        let (x1, y1) = (right(r).min(right(desktop)), bottom(r).min(bottom(desktop)));
        (x1 > x0 && y1 > y0).then(|| ScreenRect {
            x: x0,
            y: y0,
            width: (x1 - x0).unsigned_abs(),
            height: (y1 - y0).unsigned_abs(),
        })
    }

    /// Copy `rect` of the screen into a new bitmap, reduced to
    /// [`MAX_SIDE`] if larger.
    fn copy(rect: ScreenRect) -> Result<HBITMAP, CaptureError> {
        let (w, h) = (rect.width as i32, rect.height as i32);
        let k = (f64::from(MAX_SIDE) / f64::from(w.max(h))).min(1.0);
        let (ow, oh) = (
            ((f64::from(w) * k).round() as i32).max(1),
            ((f64::from(h) * k).round() as i32).max(1),
        );
        // SAFETY: every handle made here is released here, except the
        // bitmap, which is returned to the caller to free.
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err(failed("GetDC"));
            }
            let mem = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, ow, oh);
            let old = SelectObject(mem, bitmap);
            let copied = if k < 1.0 {
                SetStretchBltMode(mem, HALFTONE);
                StretchBlt(mem, 0, 0, ow, oh, screen, rect.x, rect.y, w, h, SRCCOPY)
            } else {
                BitBlt(mem, 0, 0, w, h, screen, rect.x, rect.y, SRCCOPY)
            };
            SelectObject(mem, old);
            DeleteDC(mem);
            ReleaseDC(null_mut(), screen);
            if copied == 0 || bitmap.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                return Err(failed("copying the screen"));
            }
            Ok(bitmap)
        }
    }

    /// Write `bitmap` to `path` as PNG with GDI+.
    fn save_png(bitmap: HBITMAP, path: &Path) -> Result<(), CaptureError> {
        static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let started = *STARTED.get_or_init(|| {
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                DebugEventCallback: 0,
                SuppressBackgroundThread: 0,
                SuppressExternalCodecs: 0,
            };
            let mut token = 0usize;
            // SAFETY: valid in and out pointers; GDI+ stays up for the
            // life of the process, so the token is never needed again.
            unsafe { GdiplusStartup(&raw mut token, &raw const input, null_mut()) == 0 }
        });
        if !started {
            return Err(failed("starting GDI+"));
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: the GDI+ image is made from a live bitmap and disposed of
        // here; the path is NUL-terminated and outlives the call.
        unsafe {
            let mut image: *mut GpBitmap = null_mut();
            if GdipCreateBitmapFromHBITMAP(bitmap, null_mut(), &raw mut image) != 0 {
                return Err(failed("GdipCreateBitmapFromHBITMAP"));
            }
            let saved = GdipSaveImageToFile(image.cast(), wide.as_ptr(), &PNG_ENCODER, null());
            GdipDisposeImage(image.cast());
            if saved != 0 {
                return Err(failed("writing the PNG"));
            }
        }
        Ok(())
    }
}

/// Spawn `cmd`, wait up to `timeout`, then check that `out_path` exists and
/// is non-empty.  Returns `Err(Timeout)` if the process takes too long, or
/// `Err(Cancelled)` when the exit status is non-zero / file is absent.
fn run_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    out_path: &std::path::Path,
) -> Result<(), CaptureError> {
    let mut child = cmd.spawn().map_err(CaptureError::Io)?;

    let deadline = std::time::Instant::now() + timeout;
    let poll_interval = Duration::from_millis(50);

    loop {
        if let Some(status) = child.try_wait().map_err(CaptureError::Io)? {
            // Process finished.
            if !status.success() {
                // Non-zero exit = user cancelled or tool failed.
                let _ = std::fs::remove_file(out_path);
                return Err(CaptureError::Cancelled);
            }
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(out_path);
            return Err(CaptureError::Timeout);
        }
        std::thread::sleep(poll_interval);
    }
}

/// Spawn `cmd`, wait up to `timeout`, and return its stdout bytes.
fn run_capture_stdout(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>, CaptureError> {
    use std::io::Read;

    let output = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());

    // Simple approach: read stdout with a deadline via polling.
    let mut child = output.spawn().map_err(CaptureError::Io)?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().map_err(CaptureError::Io)? {
            if !status.success() {
                return Err(CaptureError::Cancelled);
            }
            // Read stdout.
            let mut buf = Vec::new();
            if let Some(mut stdout) = child.stdout.take() {
                stdout.read_to_end(&mut buf).map_err(CaptureError::Io)?;
            }
            return Ok(buf);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CaptureError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Read the PNG from `path`, optionally downscale if large, delete the file,
/// and return the bytes.
fn read_and_build(path: &std::path::Path) -> Result<Vec<u8>, CaptureError> {
    if !path.exists() {
        return Err(CaptureError::Cancelled);
    }
    let bytes = std::fs::read(path).map_err(CaptureError::Io)?;
    let _ = std::fs::remove_file(path);

    if bytes.is_empty() {
        return Err(CaptureError::Cancelled);
    }

    // Downscale if the PNG is over 2 MiB using `magick convert`.
    if bytes.len() > 2 * 1024 * 1024 && which_binary("magick") {
        if let Ok(small) = downscale_png(&bytes) {
            if !small.is_empty() {
                return Ok(small);
            }
        }
    }

    Ok(bytes)
}

/// Downscale a PNG using `magick convert - -resize 1600x1600\> png:-`.
fn downscale_png(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;

    let mut child = Command::new("magick")
        .arg("convert")
        .arg("-")
        .arg("-resize")
        .arg("1600x1600>")
        .arg("png:-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes)?;
    }
    let out = child.wait_with_output()?;
    Ok(out.stdout)
}

/// Query the active window ID via `xprop -root _NET_ACTIVE_WINDOW`.
/// Returns the hex window id string (e.g. `"0x3800003"`) or `None` on any
/// failure (xprop not in PATH, no DISPLAY, no EWMH support).
///
/// This avoids the xdotool dependency while still capturing the focused
/// window rather than the entire root window.
fn active_window_id_xprop() -> Option<String> {
    if !which_binary("xprop") {
        return None;
    }
    let out = Command::new("xprop").args(["-root", "_NET_ACTIVE_WINDOW"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    // Output format: "_NET_ACTIVE_WINDOW(WINDOW): window id # 0xe0000e"
    // The hex id is always the last whitespace-delimited token.
    let text = std::str::from_utf8(&out.stdout).ok()?;
    let id = text.split_whitespace().last()?;
    // Sanity check: must start with "0x" and be a valid hex window id.
    if id.starts_with("0x") && id.len() > 2 && u64::from_str_radix(&id[2..], 16).is_ok() {
        Some(id.to_string())
    } else {
        None
    }
}

/// Where on the screen an automatic capture by `rung` came from: the active
/// window for the tools that grab it, the whole screen for the one that
/// grabs everything. `None` off X11 and for tools whose target is not known.
fn x11_rect_of(rung: RungKind) -> Option<ScreenRect> {
    if std::env::var_os("DISPLAY").is_none() || !which_binary("xwininfo") {
        return None;
    }
    let target = match rung {
        RungKind::Scrot | RungKind::MaimAuto => vec!["-id".to_string(), active_window_id_xprop()?],
        // `import` falls back to the whole screen when no window is active.
        RungKind::ImportAuto => active_window_id_xprop()
            .map_or_else(|| vec!["-root".to_string()], |id| vec!["-id".to_string(), id]),
        RungKind::GnomeScreenshotAuto => vec!["-root".to_string()],
        _ => return None,
    };
    let out = Command::new("xwininfo").args(&target).output().ok()?;
    out.status.success().then(|| parse_xwininfo(&String::from_utf8_lossy(&out.stdout))).flatten()
}

/// Read a window's place on the screen out of `xwininfo`'s report.
fn parse_xwininfo(text: &str) -> Option<ScreenRect> {
    let field = |name: &str| {
        text.lines().find_map(|l| l.trim().strip_prefix(name)).map(str::trim).map(str::to_owned)
    };
    Some(ScreenRect {
        x: field("Absolute upper-left X:")?.parse().ok()?,
        y: field("Absolute upper-left Y:")?.parse().ok()?,
        width: field("Width:")?.parse().ok()?,
        height: field("Height:")?.parse().ok()?,
    })
}

/// Whether an image of `width` by `height` could be a picture of `rect`,
/// possibly reduced: same proportions to within 1.5%. A mismatch means the
/// tool captured something other than the window that was asked about, and
/// a position mapped through the wrong rectangle is worse than none.
fn same_shape(rect: ScreenRect, width: u32, height: u32) -> bool {
    if rect.width == 0 || rect.height == 0 || width == 0 || height == 0 {
        return false;
    }
    let a = f64::from(rect.width) / f64::from(rect.height);
    let b = f64::from(width) / f64::from(height);
    (a / b - 1.0).abs() < 0.015
}

// ── PNG dimension parser ──────────────────────────────────────────────────────

/// Parse the width and height from a PNG header without pulling in an image
/// crate.  The IHDR chunk always starts at byte 8 and contains dimensions at
/// offsets 16..20 (width) and 20..24 (height).
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 {
        return None;
    }
    if &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

// ── PATH probe ────────────────────────────────────────────────────────────────

/// Return `true` when `tool` is found in `$PATH`.
pub fn which_binary(tool: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|p| p.join(tool).is_file())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal 24-byte PNG-like header with given dimensions.
    fn make_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(24);
        v.extend_from_slice(b"\x89PNG\r\n\x1a\n"); // 8 bytes magic
        v.extend_from_slice(&[0, 0, 0, 13]); // IHDR length = 13 bytes
        v.extend_from_slice(b"IHDR"); // chunk type
        v.extend_from_slice(&width.to_be_bytes());
        v.extend_from_slice(&height.to_be_bytes());
        // total = 8 + 4 + 4 + 4 + 4 = 24 bytes — exactly what parse_png_dimensions needs
        v
    }

    #[test]
    fn parse_png_dimensions_valid() {
        let data = make_png_header(1024, 768);
        let result = parse_png_dimensions(&data);
        assert_eq!(result, Some((1024, 768)));
    }

    #[test]
    fn parse_png_dimensions_too_short() {
        let data = vec![0u8; 23];
        assert_eq!(parse_png_dimensions(&data), None);
    }

    #[test]
    fn parse_png_dimensions_wrong_magic() {
        let mut data = make_png_header(100, 100);
        data[0] = 0x00; // corrupt magic
        assert_eq!(parse_png_dimensions(&data), None);
    }

    #[test]
    fn detect_wayland_only_no_import() {
        let wayland = std::ffi::OsStr::new("wayland-0");
        let probe = GrabberProbe::detect_from_env(Some(wayland), None);
        assert_eq!(probe.session, SessionType::Wayland);
        assert!(!probe.has_display);
        // Portal is always in auto_rungs on Wayland.
        assert!(probe.auto_rungs.contains(&RungKind::Portal));
        // ImportAuto must NOT be present without DISPLAY.
        assert!(!probe.auto_rungs.contains(&RungKind::ImportAuto));
    }

    #[test]
    fn detect_wayland_with_display_includes_import() {
        let wayland = std::ffi::OsStr::new("wayland-0");
        let display = std::ffi::OsStr::new(":0");
        // Even without import in PATH this test validates that the unfiltered
        // list includes ImportAuto — we check has_display flag instead.
        let probe = GrabberProbe::detect_from_env(Some(wayland), Some(display));
        assert!(probe.has_display);
        // If `import` is in PATH it would appear; if not, it is filtered.
        // We can only assert has_display is true.
        assert_eq!(probe.session, SessionType::Wayland);
    }

    #[test]
    fn detect_x11_only() {
        let display = std::ffi::OsStr::new(":0");
        let probe = GrabberProbe::detect_from_env(None, Some(display));
        assert_eq!(probe.session, SessionType::X11);
        // Portal should NOT be in X11 rungs.
        assert!(!probe.auto_rungs.contains(&RungKind::Portal));
        assert!(!probe.auto_rungs.contains(&RungKind::GrimSlurp));
        // Scrot would be included if in PATH; since we can't guarantee it in
        // CI, just verify the session is correct.
    }

    #[test]
    fn capture_returns_no_tool_available_when_no_rungs() {
        let probe = GrabberProbe {
            session: SessionType::X11,
            auto_rungs: Vec::new(),
            select_rungs: Vec::new(),
            has_display: false,
        };
        let result = probe.capture(CaptureMode::Automatic, None);
        assert!(matches!(result, Err(CaptureError::NoToolAvailable)));
    }

    #[test]
    fn capture_mock_success() {
        // Verify parse_png_dimensions on a valid header directly.
        let header = make_png_header(800, 600);
        let (w, h) = parse_png_dimensions(&header).unwrap();
        assert_eq!(w, 800);
        assert_eq!(h, 600);
    }

    #[test]
    fn capture_privacy_gate_blocks_private_windows() {
        // Even with no tools the privacy gate fires first.
        let probe = GrabberProbe {
            session: SessionType::X11,
            auto_rungs: vec![], // irrelevant — gate fires before rung walk
            select_rungs: vec![],
            has_display: false,
        };
        for class in ["keepassxc", "KeePassXC", "bitwarden", "1password", "seahorse"] {
            let result = probe.capture(CaptureMode::Automatic, Some(class));
            assert!(
                matches!(result, Err(CaptureError::PrivateWindow)),
                "expected PrivateWindow for class {class}"
            );
        }
    }

    #[test]
    fn capture_privacy_gate_passes_for_interactive() {
        // Privacy gate only applies to Automatic mode.
        let probe = GrabberProbe {
            session: SessionType::X11,
            auto_rungs: vec![],
            select_rungs: vec![], // no rungs → NoToolAvailable (not PrivateWindow)
            has_display: false,
        };
        let result = probe.capture(CaptureMode::Interactive, Some("keepassxc"));
        assert!(matches!(result, Err(CaptureError::NoToolAvailable)));
    }

    #[test]
    fn capture_privacy_gate_passes_for_normal_window() {
        let probe = GrabberProbe {
            session: SessionType::X11,
            auto_rungs: vec![],
            select_rungs: vec![],
            has_display: false,
        };
        // Non-private class with no rungs → NoToolAvailable (not PrivateWindow).
        let result = probe.capture(CaptureMode::Automatic, Some("firefox"));
        assert!(matches!(result, Err(CaptureError::NoToolAvailable)));
    }

    #[test]
    fn xwininfo_report_is_read() {
        let text = "\nxwininfo: Window id: 0x1c00003 \"kitty\"\n\n  Absolute upper-left X:  12\n  \
                    Absolute upper-left Y:  34\n  Relative upper-left X:  0\n  Relative upper-left Y:  0\n  \
                    Width: 1896\n  Height: 1130\n  Depth: 32\n";
        assert_eq!(
            parse_xwininfo(text),
            Some(ScreenRect { x: 12, y: 34, width: 1896, height: 1130 })
        );
        assert_eq!(parse_xwininfo("xwininfo: error: No such window"), None);
    }

    #[test]
    fn a_rectangle_of_another_shape_is_not_trusted() {
        let r = ScreenRect { x: 0, y: 0, width: 1920, height: 1200 };
        assert!(same_shape(r, 1920, 1200));
        assert!(same_shape(r, 1600, 1000), "reduced, same proportions");
        assert!(!same_shape(r, 1896, 1130), "a window, not the screen");
        assert!(!same_shape(r, 0, 0));
    }

    #[test]
    fn password_managers_are_known_by_any_of_their_names() {
        assert!(is_private_window("keepassxc"));
        assert!(is_private_window("KeePassXC.exe"));
        assert!(is_private_window("com.bitwarden.desktop"));
        assert!(is_private_window("1Password.exe"));
        assert!(!is_private_window("Code.exe"));
        assert!(!is_private_window("org.mozilla.firefox"));
    }
}
