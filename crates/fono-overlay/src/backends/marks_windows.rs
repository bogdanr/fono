// SPDX-License-Identifier: GPL-3.0-only
//! Marks on Windows: one layered, click-through tool window per mark.
//!
//! Made like the status panel's window ([`super::windows`]): `WS_EX_LAYERED`
//! fed a premultiplied picture by `UpdateLayeredWindow`, `WS_EX_TRANSPARENT`
//! so clicks go through, `WS_EX_NOACTIVATE` so focus stays put, topmost.
//!
//! Positions are physical pixels, the units the capture records: this
//! thread is per-monitor DPI aware, as the capture is while it copies. Each
//! mark is painted at the scale of the monitor it is on.
//!
//! Marks go on the first key or button press anywhere, as on X11. Windows
//! lets any program watch input with low-level hooks, no permission asked;
//! they are set only while marks are up, and Fono's own typed input
//! (flagged injected) is not counted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetSystemMetrics, MsgWaitForMultipleObjects, PeekMessageW, RegisterClassW, SetWindowsHookExW,
    ShowWindow, TranslateMessage, UnhookWindowsHookEx, UpdateLayeredWindow, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_REMOVE, QS_ALLINPUT, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOWNOACTIVATE, ULW_ALPHA, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::marks::{paint, Mark, MarkCmd, SizeFn, MARK_TIMEOUT};

/// How often the channel is looked at while marks are up. Input reaches the
/// hooks at once: the wait ends on any message.
const WATCH_EVERY_MS: u32 = 30;

/// A press this soon after the marks went up is the tail of whatever put
/// them up, not the user moving on.
const WATCH_GRACE: Duration = Duration::from_millis(300);

/// Set by the hooks on a key or button press.
static PRESSED: AtomicBool = AtomicBool::new(false);

pub fn spawn() -> (Sender<MarkCmd>, SizeFn) {
    let (tx, rx) = channel();
    // A thread that cannot be started leaves the channel without a reader:
    // marks are then dropped, which is all a missing layer would do.
    let _ = std::thread::Builder::new().name("fono-marks-win32".into()).spawn(move || run(&rx));
    let size: SizeFn = Arc::new(|| {
        let _aware = DpiAware::new();
        // SAFETY: plain metric queries.
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        (w > 0 && h > 0).then(|| (f64::from(w), f64::from(h)))
    });
    (tx, size)
}

/// Per-monitor DPI awareness for the calling thread until dropped.
struct DpiAware(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);

impl DpiAware {
    fn new() -> Self {
        // SAFETY: plain call; the previous context is restored on drop.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, lparam points at a KBDLLHOOKSTRUCT.
        let key = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if down && key.flags & LLKHF_INJECTED == 0 {
            PRESSED.store(true, Ordering::Relaxed);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL, lparam points at an MSLLHOOKSTRUCT.
        let mouse = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let down = matches!(
            wparam as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        );
        if down && mouse.flags & LLMHF_INJECTED == 0 {
            PRESSED.store(true, Ordering::Relaxed);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn run(rx: &Receiver<MarkCmd>) {
    // Windows made on this thread take its awareness, so they are placed
    // in physical pixels too. Kept for the thread's life.
    std::mem::forget(DpiAware::new());
    let class = wide("FonoMarkWindowClass");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        // SAFETY: the handle of this executable.
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    // SAFETY: `wc` is complete and its class name outlives the thread's
    // windows (it lives as long as this function).
    unsafe { RegisterClassW(&raw const wc) };
    let font = crate::renderer::load_system_font();
    let mut windows: Vec<HWND> = Vec::new();
    let mut hooks: Vec<HHOOK> = Vec::new();
    // When the marks went up, while any are.
    let mut shown: Option<Instant> = None;
    loop {
        let cmd = if let Some(since) = shown {
            // SAFETY: no handles; wakes on any message or after the wait.
            unsafe {
                MsgWaitForMultipleObjects(0, std::ptr::null(), 0, WATCH_EVERY_MS, QS_ALLINPUT);
            }
            pump();
            match rx.try_recv() {
                Ok(cmd) => cmd,
                Err(TryRecvError::Disconnected) => MarkCmd::Shutdown,
                Err(TryRecvError::Empty) => {
                    if since.elapsed() < WATCH_GRACE {
                        PRESSED.store(false, Ordering::Relaxed);
                    }
                    if !PRESSED.load(Ordering::Relaxed) && since.elapsed() < MARK_TIMEOUT {
                        continue;
                    }
                    MarkCmd::Clear
                }
            }
        } else {
            rx.recv().unwrap_or(MarkCmd::Shutdown)
        };
        take_down(&mut windows, &mut hooks);
        shown = None;
        match cmd {
            MarkCmd::Show(marks) => {
                windows = marks.iter().filter_map(|m| put_up(m, font.as_ref(), &class)).collect();
                if !windows.is_empty() {
                    PRESSED.store(false, Ordering::Relaxed);
                    hooks = watch();
                    shown = Some(Instant::now());
                }
            }
            MarkCmd::Clear => {}
            MarkCmd::Shutdown => return,
        }
    }
}

/// Serve whatever is queued for this thread, the hooks' calls among it.
fn pump() {
    // SAFETY: `msg` is written by PeekMessageW before it is read.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

fn watch() -> Vec<HHOOK> {
    // SAFETY: both procedures are `extern "system"` and live for the
    // program; low-level hooks run on this thread, which pumps while set.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        [
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0),
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0),
        ]
        .into_iter()
        .filter(|h| !h.is_null())
        .collect()
    }
}

fn take_down(windows: &mut Vec<HWND>, hooks: &mut Vec<HHOOK>) {
    // SAFETY: the windows and hooks were made on this thread and are
    // released once.
    unsafe {
        for hook in hooks.drain(..) {
            UnhookWindowsHookEx(hook);
        }
        for hwnd in windows.drain(..) {
            DestroyWindow(hwnd);
        }
    }
}

/// Paint `mark` for the monitor it is on and show it in a window of its
/// own. `None` when Windows would not make the window.
fn put_up(mark: &Mark, font: Option<&ab_glyph::FontArc>, class: &[u16]) -> Option<HWND> {
    // SAFETY: plain queries; `info` is sized as the call requires.
    let (monitor, scale) = unsafe {
        let hmon = MonitorFromPoint(POINT { x: mark.x, y: mark.y }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &raw mut info) == 0 {
            return None;
        }
        let (mut dx, mut dy) = (0u32, 0u32);
        let ok = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dx, &raw mut dy) == 0;
        (info.rcMonitor, if ok && dx > 0 { dx as f32 / 96.0 } else { 1.0 })
    };
    let RECT { left, top, right, bottom } = monitor;
    // Painted in the monitor's own terms, so a label is kept on it.
    let mut local = mark.clone();
    local.x -= left;
    local.y -= top;
    let size = ((right - left).max(1).unsigned_abs(), (bottom - top).max(1).unsigned_abs());
    let sprite = paint(&local, font, scale, size);
    let (w, h) = (sprite.width as i32, sprite.height as i32);
    if w <= 0 || h <= 0 {
        return None;
    }
    let ex_style =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let title = wide("Fono mark");
    // SAFETY: the class was registered on this thread; every GDI object
    // made here is released here; the DIB holds exactly w * h pixels.
    unsafe {
        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            sprite.x + left,
            sprite.y + top,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        let memdc = CreateCompatibleDC(std::ptr::null_mut());
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB as u32,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let bmi = BITMAPINFO { bmiHeader: header, bmiColors: [std::mem::zeroed()] };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            memdc,
            &raw const bmi,
            DIB_RGB_COLORS,
            &raw mut bits,
            std::ptr::null_mut(),
            0,
        );
        let mut shown = false;
        if !dib.is_null() && !bits.is_null() {
            // Premultiplied 0xAARRGGBB is the BGRA a 32-bit DIB holds.
            std::ptr::copy_nonoverlapping(
                sprite.pixels.as_ptr(),
                bits.cast::<u32>(),
                sprite.pixels.len().min((w * h) as usize),
            );
            let old = SelectObject(memdc, dib);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let dst = POINT { x: sprite.x + left, y: sprite.y + top };
            let src = POINT { x: 0, y: 0 };
            let size = SIZE { cx: w, cy: h };
            shown = UpdateLayeredWindow(
                hwnd,
                std::ptr::null_mut(),
                &raw const dst,
                &raw const size,
                memdc,
                &raw const src,
                0,
                &raw const blend,
                ULW_ALPHA,
            ) != 0;
            SelectObject(memdc, old);
            DeleteObject(dib);
        }
        DeleteDC(memdc);
        if !shown {
            DestroyWindow(hwnd);
            return None;
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(hwnd)
    }
}
