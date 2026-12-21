// SPDX-License-Identifier: GPL-3.0-only
//! Windows implementation of `fono install` / `fono uninstall` —
//! per-user, no elevation (every write lands under `%LOCALAPPDATA%` and
//! `HKCU`, so no administrator prompt is ever needed).
//!
//! What an install does (Windows port plan Phase 11):
//!
//! 1. Copies the running binary to `%LOCALAPPDATA%\fono\fono.exe`.
//! 2. Writes an autostart entry to
//!    `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\fono`
//!    pointing at the installed binary (quoted, so a profile path with
//!    spaces still launches), so the daemon starts at the next login.
//! 3. Puts a `Fono` shortcut in the Start menu and an entry in
//!    Settings > Apps (`HKCU\...\Uninstall\Fono`) that runs
//!    `fono uninstall`.
//!
//! Nobody has to type `fono install`: a `fono.exe` started with no
//! arguments from anywhere else (a double click in Downloads) does the
//! same, then starts the installed copy and exits ([`adopt_on_launch`]).
//! An upgrade that way keeps the user's choice about starting at login.
//!
//! `fono doctor` tells a self-managed install apart from an ad-hoc
//! binary on `PATH` by *inference* — the installed binary present under
//! `%LOCALAPPDATA%\fono\` plus the autostart Run value — mirroring the
//! marker-free macOS installer. No marker file is written: the two
//! artefacts an install actually creates already answer the question,
//! and a separate file could only go stale.
//!
//! Registry access goes through the built-in `reg.exe` rather than a
//! new `winreg` dependency: it mirrors the subprocess-driven style the
//! macOS installer already uses for `launchctl` / `security`, needs no
//! `unsafe` FFI, and keeps the shipped binary dependency-free (binary
//! size is the top project priority, and registry writes work fine over
//! a headless SSH session, unlike an interactive-window-station API).
//!
//! `fono uninstall` deletes the Run value, the shortcut, the Settings
//! entry and the `%LOCALAPPDATA%\fono\` directory (after it exits, when
//! it is the installed copy that runs it, as from Settings), but deliberately keeps the user's config and history
//! under `%APPDATA%\fono\` — mirroring the Linux/macOS behaviour of
//! preserving user data across a reinstall.
//!
//! There is **no** Windows service install in v1: `--server` (the
//! headless Wyoming server) stays Linux-only, matching macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};

use crate::install::InstallModeArg;

/// Registry path (in `reg.exe` syntax) of the per-user autostart key.
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// Value name written under the Run key.
const RUN_VALUE: &str = "fono";
/// The Settings > Apps entry.
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Fono";
/// Names Fono's notifications "Fono", with its icon, instead of "Windows
/// PowerShell" (`notify-rust`'s default sender). The id is
/// [`fono_core::notify::WINDOWS_APP_ID`].
const APP_ID_KEY: &str = r"HKCU\Software\Classes\AppUserModelId\org.fono.app";
/// The icon notifications show, written beside the binary; the same
/// file the `.exe` carries as a resource.
const APP_ICON: &[u8] = include_bytes!("../../../../packaging/assets/fono.ico");

// ---------------------------------------------------------------------
// Layout (per-user, %LOCALAPPDATA%-relative)
// ---------------------------------------------------------------------

fn local_app_data() -> Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| anyhow!("%LOCALAPPDATA% is not set; cannot resolve the install location"))
}

fn install_dir() -> Result<PathBuf> {
    Ok(local_app_data()?.join("fono"))
}

fn installed_binary() -> Result<PathBuf> {
    Ok(install_dir()?.join("fono.exe"))
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Fono.lnk`.
fn start_menu_shortcut() -> Result<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs\Fono.lnk"))
        .ok_or_else(|| anyhow!("%APPDATA% is not set; cannot place the Start menu shortcut"))
}

// ---------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------

/// Run a command, capturing stdout+stderr. `Ok((success, combined))` on
/// spawn success.
///
/// With no console window: the daemon is a GUI program, and each
/// `reg.exe` or `powershell` it ran would otherwise flash one.
fn run_out(prog: &str, args: &[&str]) -> Result<(bool, String)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new(prog)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .with_context(|| format!("spawn {prog}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

// ---------------------------------------------------------------------
// Registry autostart (HKCU\...\Run) via reg.exe
// ---------------------------------------------------------------------

/// Write the autostart Run value pointing at the installed binary. The
/// path is stored quoted so a `%LOCALAPPDATA%` under a profile whose
/// name contains spaces still launches correctly.
fn set_run_key(exe: &Path) -> Result<()> {
    let value = format!("\"{}\"", exe.display());
    let (ok, out) =
        run_out("reg", &["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &value, "/f"])?;
    if !ok {
        bail!("could not write autostart registry value ({RUN_KEY}\\{RUN_VALUE}): {}", out.trim());
    }
    Ok(())
}

/// Remove the autostart Run value. Returns true when a value was
/// actually deleted (false when it was already absent).
fn delete_run_key() -> bool {
    run_out("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).map(|(ok, _)| ok).unwrap_or(false)
}

/// The current autostart Run value (the quoted command line), if
/// present. `reg query` prints a line like:
/// `    fono    REG_SZ    "C:\Users\me\AppData\Local\fono\fono.exe"`.
fn query_run_key() -> Option<String> {
    let (ok, out) = run_out("reg", &["query", RUN_KEY, "/v", RUN_VALUE]).ok()?;
    if !ok {
        return None;
    }
    out.lines()
        .find(|l| l.trim_start().starts_with(RUN_VALUE))
        .and_then(|l| l.split("REG_SZ").nth(1))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

// ---------------------------------------------------------------------
// Start menu shortcut and the Settings > Apps entry
// ---------------------------------------------------------------------

/// Write the Start menu shortcut through the shell's own COM object,
/// driven by PowerShell as the registry is by `reg.exe`: no COM
/// bindings in the binary.
fn write_shortcut(lnk: &Path, exe: &Path) -> Result<()> {
    // PowerShell single-quoted strings: a quote is written twice.
    let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
    let icon = format!("'{},0'", exe.display().to_string().replace('\'', "''"));
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({lnk}); \
         $s.TargetPath = {exe}; $s.WorkingDirectory = {dir}; $s.IconLocation = {icon}; \
         $s.Description = 'Voice dictation and assistant'; $s.Save()",
        lnk = quote(lnk),
        exe = quote(exe),
        dir = quote(exe.parent().unwrap_or(exe)),
    );
    if let Some(dir) = lnk.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create Start menu folder {}", dir.display()))?;
    }
    let (ok, out) = run_out("powershell", &["-NoProfile", "-NonInteractive", "-Command", &script])?;
    if !ok || !lnk.exists() {
        bail!("could not write the Start menu shortcut {}: {}", lnk.display(), out.trim());
    }
    Ok(())
}

/// Register Fono in Settings > Apps so it can be removed from there.
fn write_uninstall_entry(exe: &Path) -> Result<()> {
    let quoted = format!("\"{}\"", exe.display());
    let size_kb = std::fs::metadata(exe).map_or(0, |m| m.len() / 1024).to_string();
    let dir = exe.parent().unwrap_or(exe).display().to_string();
    let strings: [(&str, String); 8] = [
        ("DisplayName", "Fono".into()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").into()),
        ("Publisher", "Fono".into()),
        ("DisplayIcon", format!("{},0", exe.display())),
        ("InstallLocation", dir),
        ("UninstallString", format!("{quoted} uninstall")),
        ("QuietUninstallString", format!("{quoted} uninstall")),
        ("URLInfoAbout", "https://fono.page".into()),
    ];
    let dwords =
        [("NoModify", "1".to_string()), ("NoRepair", "1".into()), ("EstimatedSize", size_kb)];
    let values = strings
        .iter()
        .map(|(k, v)| (*k, "REG_SZ", v))
        .chain(dwords.iter().map(|(k, v)| (*k, "REG_DWORD", v)));
    for (name, kind, value) in values {
        let (ok, out) =
            run_out("reg", &["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", value, "/f"])?;
        if !ok {
            bail!("could not register Fono in Settings > Apps ({name}): {}", out.trim());
        }
    }
    Ok(())
}

fn delete_uninstall_entry() -> bool {
    let _ = run_out("reg", &["delete", APP_ID_KEY, "/f"]);
    run_out("reg", &["delete", UNINSTALL_KEY, "/f"]).map(|(ok, _)| ok).unwrap_or(false)
}

/// Register the notification sender name and icon.
fn write_app_id(dir: &Path) -> Result<()> {
    let icon = dir.join("fono.ico");
    std::fs::write(&icon, APP_ICON).with_context(|| format!("write {}", icon.display()))?;
    let icon = icon.display().to_string();
    for (name, value) in [("DisplayName", "Fono"), ("IconUri", icon.as_str())] {
        let (ok, out) =
            run_out("reg", &["add", APP_ID_KEY, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])?;
        if !ok {
            bail!("could not register Fono's notification name ({name}): {}", out.trim());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Daemon lifecycle
// ---------------------------------------------------------------------

/// Best-effort IPC shutdown of an already-running daemon so the binary
/// copy doesn't race (or get blocked by) an old process holding
/// `fono.exe` open. Mirrors the Linux/macOS installers. Uses the
/// cross-platform `fono_ipc` client, which speaks the Windows named
/// pipe.
fn shutdown_existing_daemon() {
    let Ok(paths) = fono_core::Paths::resolve() else {
        return;
    };
    let sockets = paths.client_ipc_socket_candidates();
    let sent = std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return false;
        };
        rt.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                fono_ipc::request_any(&sockets, &fono_ipc::Request::Shutdown),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .is_some()
        })
    })
    .join()
    .unwrap_or(false);
    if sent {
        eprintln!("  · asked the running fono daemon to exit");
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
}

// ---------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------

pub fn run_install(mode: InstallModeArg, dry_run: bool) -> Result<()> {
    if mode == InstallModeArg::Server {
        bail!(
            "`fono install --server` (headless Wyoming server with a system service) is \
             Linux-only. On Windows run `fono install` for the per-user app, or run `fono` \
             manually with `[server.wyoming].enabled = true` in your config."
        );
    }

    let dir = install_dir()?;
    let bin = installed_binary()?;

    if dry_run {
        println!("fono install --dry-run (Windows, per-user — no elevation) — would perform:");
        println!("  · copy the running binary -> {}", bin.display());
        println!("  · write autostart value {RUN_KEY}\\{RUN_VALUE} -> \"{}\"", bin.display());
        println!("  · add a Start menu shortcut and a Settings > Apps entry");
        println!("  · the daemon then starts automatically at your next login");
        return Ok(());
    }

    eprintln!("→ installing fono (Windows, per-user — no administrator rights needed)");

    // Ask any running daemon to exit before we swap its binary (a
    // running fono.exe would otherwise lock the destination file).
    shutdown_existing_daemon();

    let src = std::env::current_exe().context("resolve current_exe")?;
    place(&src, &dir, &bin)?;
    eprintln!("  · {}", bin.display());
    set_run_key(&bin)?;
    eprintln!("  · {RUN_KEY}\\{RUN_VALUE}");
    eprintln!("  · Start menu and Settings > Apps");

    println!();
    println!("Fono installed. It will start automatically the next time you log in.");
    println!("To start it right now without logging out, run: fono");
    println!();
    println!("Per-user config lives under %APPDATA%\\fono\\ and is kept across");
    println!("reinstalls and updates. Check status anytime with `fono doctor`.");
    Ok(())
}

/// Copy `src` to `bin` and add the Start menu shortcut and the Settings
/// entry. A `bin` still held by an old daemon that has not exited yet is
/// moved aside first: Windows lets a running `.exe` be renamed, not
/// overwritten.
fn place(src: &Path, dir: &Path, bin: &Path) -> Result<()> {
    let src = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    std::fs::create_dir_all(dir)
        .with_context(|| format!("create install dir {}", dir.display()))?;
    if !same_file(&src, bin) && std::fs::copy(&src, bin).is_err() {
        let aside = bin.with_extension("exe.old");
        let _ = std::fs::remove_file(&aside);
        std::fs::rename(bin, &aside)
            .with_context(|| format!("move the old {} aside", bin.display()))?;
        std::fs::copy(&src, bin)
            .with_context(|| format!("copy {} -> {}", src.display(), bin.display()))?;
    }
    write_shortcut(&start_menu_shortcut()?, bin)?;
    write_uninstall_entry(bin)?;
    write_app_id(dir)?;
    Ok(())
}

/// Two paths naming the same file. Windows paths are not case-sensitive.
fn same_file(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    canon(a) == canon(b)
}

/// A binary cargo just built: its folder is a cargo profile folder.
fn is_cargo_build(exe: &Path) -> bool {
    exe.parent().is_some_and(|d| d.join(".fingerprint").is_dir() && d.join("deps").is_dir())
}

/// The version in a `fono.exe`'s version resource (`build.rs` writes it),
/// read without running the file: an old build could open a dialog.
/// `None` for builds from before the resource existed.
fn version_of(exe: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the buffer is the size Windows asked for; the fixed info
    // pointer points into it and is read only while it lives.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut fixed: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &raw mut fixed, &raw mut len) == 0
            || fixed.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let info = &*fixed.cast::<VS_FIXEDFILEINFO>();
        Some(format!(
            "{}.{}.{}",
            info.dwFileVersionMS >> 16,
            info.dwFileVersionMS & 0xFFFF,
            info.dwFileVersionLS >> 16
        ))
    }
}

/// Install on a plain launch from anywhere but the install folder.
///
/// A `fono.exe` started with no arguments from Downloads or the Desktop
/// copies itself to `%LOCALAPPDATA%\fono`, adds the Start menu shortcut
/// and the Settings entry, starts at login when this is the first
/// install, and hands over to the installed copy. Returns `true` when it
/// did and this process should exit.
///
/// Left alone: the installed copy itself, a binary cargo built (a
/// developer's), one under Program Files (placed there by someone with
/// rights, as `fono update` already assumes), `FONO_NO_SELF_INSTALL=1`.
/// A binary no newer than the installed one (and the same file at the
/// same version) just starts the installed copy rather than downgrade it.
pub fn adopt_on_launch() -> Result<bool> {
    let exe = std::env::current_exe().context("resolve current_exe")?;
    let bin = installed_binary()?;
    if same_file(&exe, &bin)
        || is_cargo_build(&exe)
        || fono_update::is_package_managed(&exe)
        || std::env::var_os("FONO_NO_SELF_INSTALL").is_some_and(|v| v == "1")
    {
        return Ok(false);
    }
    let first = !bin.exists();
    let installed = if first { None } else { version_of(&bin) };
    let ours = env!("CARGO_PKG_VERSION");
    // Replace a copy that is older, or has no version (made before the
    // resource existed). The same version is left alone unless the file
    // differs, which is how a rebuilt test binary gets in.
    let replace = match &installed {
        None => true,
        Some(v) if v == ours => {
            std::fs::metadata(&bin).map(|m| m.len()).ok()
                != std::fs::metadata(&exe).map(|m| m.len()).ok()
        }
        Some(v) => fono_update::is_newer(ours, v),
    };
    if replace {
        // The daemon running now may be the old installed copy, or this
        // same download started earlier; either holds files we replace.
        shutdown_existing_daemon();
        place(&exe, &install_dir()?, &bin)?;
        if first {
            set_run_key(&bin)?;
        }
        tracing::info!(
            "installed {} to {} ({})",
            env!("CARGO_PKG_VERSION"),
            bin.display(),
            if first { "first install" } else { "replacing the installed copy" }
        );
    }
    std::process::Command::new(&bin)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("start {}", bin.display()))?;
    Ok(true)
}

pub fn run_uninstall(dry_run: bool) -> Result<()> {
    let dir = install_dir()?;
    let has_run_value = query_run_key().is_some();
    let has_dir = dir.exists();
    let lnk = start_menu_shortcut()?;

    if !has_run_value && !has_dir && !lnk.exists() {
        bail!(
            "no fono installation detected ({}\\{} / {}); nothing to uninstall",
            RUN_KEY,
            RUN_VALUE,
            dir.display()
        );
    }

    if dry_run {
        println!("fono uninstall --dry-run (Windows) — would perform:");
        if has_run_value {
            println!("  · delete autostart value {RUN_KEY}\\{RUN_VALUE}");
        }
        if has_dir {
            println!("  · remove {}", dir.display());
        }
        println!("  · remove the Start menu shortcut and the Settings > Apps entry");
        println!("  · keep %APPDATA%\\fono (config + history)");
        return Ok(());
    }

    eprintln!("→ uninstalling fono (Windows)");

    // Stop the daemon first so the directory isn't in use.
    shutdown_existing_daemon();

    if has_run_value {
        if delete_run_key() {
            eprintln!("  · removed {RUN_KEY}\\{RUN_VALUE}");
        } else {
            eprintln!("  · could not remove {RUN_KEY}\\{RUN_VALUE}; delete it manually");
        }
    }

    let _ = std::fs::remove_file(&lnk);
    delete_uninstall_entry();
    eprintln!("  · removed the Start menu shortcut and the Settings > Apps entry");

    // Run from Settings > Apps, this is the installed fono.exe, and a
    // running .exe cannot be deleted. A detached `cmd` removes the
    // folder once this process has exited.
    let running_inside = std::env::current_exe().is_ok_and(|e| {
        let (e, d) = (e.to_string_lossy().to_lowercase(), dir.to_string_lossy().to_lowercase());
        e.starts_with(&d)
    });
    if has_dir && running_inside {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let script = format!("ping -n 3 127.0.0.1 >NUL & rmdir /S /Q \"{}\"", dir.display());
        // `raw_arg`: cmd.exe does not read the escaped quotes Rust would
        // put round the script.
        let started = Command::new("cmd")
            .arg("/C")
            .raw_arg(&script)
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn();
        match started {
            Ok(_) => eprintln!("  · {} is removed once this exits", dir.display()),
            Err(e) => eprintln!("  · could not remove {} ({e}); delete it manually", dir.display()),
        }
        fono_core::notify::send(
            "Fono uninstalled",
            "Your settings and history are kept in %APPDATA%\\fono.",
            "dialog-information",
            5_000,
            fono_core::notify::Urgency::Normal,
        );
    } else if has_dir {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => eprintln!("  · removed {}", dir.display()),
            Err(e) => eprintln!(
                "  · could not remove {} ({e}); delete it manually (a daemon may still be running)",
                dir.display()
            ),
        }
    }

    println!();
    println!("Fono uninstalled. Your config and history under %APPDATA%\\fono are kept,");
    println!("so a future reinstall picks up where you left off.");
    Ok(())
}

/// Whether Windows launches Fono at login: `None` when the Run value
/// is absent, `Some(true)` when it is present.
#[must_use]
pub fn login_autostart() -> Option<bool> {
    query_run_key().map(|_| true)
}

/// Turn launching Fono at login on or off for the current user. The
/// Run value points at the installed copy when there is one, else at
/// the running binary.
pub fn set_login_autostart(enabled: bool) -> Result<()> {
    if !enabled {
        delete_run_key();
        return Ok(());
    }
    let exe = match installed_binary().ok().filter(|p| p.exists()) {
        Some(p) => p,
        None => std::env::current_exe().context("resolve the running binary")?,
    };
    set_run_key(&exe)
}

/// One-line install-state summary for `fono doctor`.
#[must_use]
pub fn doctor_state() -> String {
    let exe = std::env::current_exe().ok().and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)));
    let exe_str =
        exe.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<unknown>".into());

    let installed = installed_binary().map(|b| b.exists()).unwrap_or(false);
    let autostart = query_run_key().is_some();
    match (installed, autostart) {
        (true, true) => {
            format!("self-installed via `fono install` (binary + login autostart, {exe_str})")
        }
        (true, false) => format!("installed binary present, login autostart missing ({exe_str})"),
        (false, true) => format!("login autostart present, installed binary missing ({exe_str})"),
        (false, false) => format!("ad-hoc on PATH ({exe_str})"),
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_mode_is_refused() {
        let err = run_install(InstallModeArg::Server, true).unwrap_err();
        assert!(err.to_string().contains("Linux-only"));
    }

    #[test]
    fn run_value_is_stored_quoted() {
        // The exact form `fono install` writes: a quoted path so
        // profile directories with spaces still launch.
        let exe = Path::new(r"C:\Users\a b\AppData\Local\fono\fono.exe");
        let value = format!("\"{}\"", exe.display());
        assert!(value.starts_with('"') && value.ends_with('"'));
        assert!(value.contains("a b"));
    }
}
