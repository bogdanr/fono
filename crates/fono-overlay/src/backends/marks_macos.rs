// SPDX-License-Identifier: GPL-3.0-only
//! Marks on macOS: one small `NSPanel` per mark.
//!
//! The panels are made like the status panel's ([`super::macos`]):
//! borderless, non-activating, transparent, ignoring the mouse, above normal
//! windows and on every Space. AppKit runs on the main thread only, which
//! the daemon parks in its pump; this thread paints the marks and hands
//! finished pictures to the main thread to put up.
//!
//! Positions arrive in points of the main display (the display
//! `screencapture -m` takes), top-left origin, as on the other backends.
//! They are painted at the display's backing scale, so a mark is as sharp as
//! the text under it, and flipped to Cocoa's bottom-left origin last.
//!
//! Unlike X11 there is no listen-only hook for key presses without the
//! Input Monitoring permission, so marks here go on the next question, on
//! Escape and after [`MARK_TIMEOUT`], not on any key.

use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSImageView, NSPanel, NSScreen, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::macos::{dispatch, has_dispatcher, image_of};
use crate::marks::{paint, Mark, MarkCmd, Shape, Sprite, MARK_TIMEOUT};

/// Above normal and floating windows, as the status panel is.
const MARK_WINDOW_LEVEL: isize = 25;

/// The main display as the main thread sees it: its frame in global points
/// (bottom-left origin) and its backing scale.
#[derive(Debug, Clone, Copy)]
struct Display {
    frame: NSRect,
    scale: f64,
}

thread_local! {
    /// Main-thread-only: the panels showing now.
    static PANELS: RefCell<Vec<Retained<NSPanel>>> = const { RefCell::new(Vec::new()) };
}

pub fn spawn() -> Result<(Sender<MarkCmd>, crate::marks::SizeFn), String> {
    if !has_dispatcher() {
        return Err("AppKit main-thread pump not installed".into());
    }
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("fono-marks-mac".into())
        .spawn(move || run(&rx))
        .map_err(|e| format!("spawn fono-marks-mac thread: {e}"))?;
    let size =
        std::sync::Arc::new(|| main_display().map(|d| (d.frame.size.width, d.frame.size.height)));
    Ok((tx, size))
}

/// Ask the main thread about the main display and wait for the answer. The
/// main display is the first in `NSScreen.screens`: the one with the menu
/// bar, which is what `screencapture -m` captures.
fn main_display() -> Option<Display> {
    let (tx, rx) = channel();
    let sent = dispatch(Box::new(move || {
        let answer = MainThreadMarker::new().and_then(|mtm| {
            let screens = NSScreen::screens(mtm);
            let screen = screens.firstObject().or_else(|| NSScreen::mainScreen(mtm))?;
            Some(Display { frame: screen.frame(), scale: screen.backingScaleFactor() })
        });
        let _ = tx.send(answer);
    }));
    if !sent {
        return None;
    }
    rx.recv_timeout(Duration::from_secs(2)).ok().flatten()
}

fn run(rx: &Receiver<MarkCmd>) {
    let font = crate::renderer::load_system_font();
    let mut clear_at: Option<Instant> = None;
    loop {
        let wait = clear_at
            .map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()));
        let cmd = match rx.recv_timeout(wait) {
            Ok(cmd) => cmd,
            Err(RecvTimeoutError::Timeout) if clear_at.is_some() => MarkCmd::Clear,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => MarkCmd::Shutdown,
        };
        clear_at = None;
        match cmd {
            MarkCmd::Show(marks) => {
                let Some(display) = main_display() else {
                    tracing::warn!("marks(mac): the main display could not be asked about");
                    continue;
                };
                let pictures: Vec<Sprite> =
                    marks.iter().map(|m| paint_scaled(m, font.as_ref(), display)).collect();
                let shown = !pictures.is_empty();
                let _ = dispatch(Box::new(move || put_up(pictures, display)));
                clear_at = shown.then(|| Instant::now() + MARK_TIMEOUT);
            }
            MarkCmd::Clear => {
                let _ = dispatch(Box::new(take_down));
            }
            MarkCmd::Shutdown => {
                let _ = dispatch(Box::new(take_down));
                return;
            }
        }
    }
}

/// Paint a mark given in points at the display's pixel density.
fn paint_scaled(mark: &Mark, font: Option<&ab_glyph::FontArc>, d: Display) -> Sprite {
    let s = d.scale;
    let px = |v: i32| (f64::from(v) * s).round() as i32;
    let len = |v: u32| (f64::from(v) * s).round() as u32;
    let mut scaled = mark.clone();
    scaled.x = px(mark.x);
    scaled.y = px(mark.y);
    scaled.shape = match mark.shape {
        Shape::Ring => Shape::Ring,
        Shape::Box { width, height } => Shape::Box { width: len(width), height: len(height) },
        Shape::Underline { width, height } => {
            Shape::Underline { width: len(width), height: len(height) }
        }
    };
    let screen = (len(d.frame.size.width as u32), len(d.frame.size.height as u32));
    paint(&scaled, font, s as f32, screen)
}

/// Main thread: replace the panels with these pictures.
#[allow(clippy::many_single_char_names)]
fn put_up(pictures: Vec<Sprite>, d: Display) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    take_down();
    let s = d.scale;
    let panels: Vec<Retained<NSPanel>> = pictures
        .into_iter()
        .filter_map(|sp| {
            let (w, h) = (f64::from(sp.width) / s, f64::from(sp.height) / s);
            let (x, top) = (f64::from(sp.x) / s, f64::from(sp.y) / s);
            // Top-left origin within the display to Cocoa's global
            // bottom-left origin.
            let origin = NSPoint::new(
                d.frame.origin.x + x,
                d.frame.origin.y + d.frame.size.height - top - h,
            );
            let rect = NSRect::new(origin, NSSize::new(w, h));
            let image = image_of(sp.pixels, sp.width, sp.height, w, h)?;
            let panel = new_panel(mtm, rect);
            let view = NSImageView::new(mtm);
            view.setImage(Some(&image));
            view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
            panel.setContentView(Some(&view));
            panel.orderFrontRegardless();
            Some(panel)
        })
        .collect();
    PANELS.with(|slot| *slot.borrow_mut() = panels);
}

/// Main thread: take every mark down.
fn take_down() {
    PANELS.with(|slot| {
        for panel in slot.borrow_mut().drain(..) {
            panel.orderOut(None);
        }
    });
}

fn new_panel(mtm: MainThreadMarker, rect: NSRect) -> Retained<NSPanel> {
    let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    // SAFETY: the designated initializer on a freshly allocated NSPanel.
    let panel: Retained<NSPanel> = unsafe {
        msg_send![
            NSPanel::alloc(mtm),
            initWithContentRect: rect,
            styleMask: mask,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };
    // Held through `Retained`; Cocoa must not also release it on close.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(MARK_WINDOW_LEVEL);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel
}
