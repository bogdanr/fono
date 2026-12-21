// SPDX-License-Identifier: GPL-3.0-only
//! Marks on X11: one small window per mark.
//!
//! Each window is override-redirect, so the window manager leaves it alone
//! and it sits above ordinary windows. Its input shape is empty, so every
//! click and key goes to whatever is underneath. Its picture is its
//! background pixmap, so the server repaints it and this thread never has to
//! answer an expose.
//!
//! With a compositor running the window has an alpha channel and soft edges.
//! Without one a window cannot be see-through, so it is cut to the shape of
//! its solid pixels instead; the edges are hard but the screen is not
//! covered. Which of the two applies is asked once per show.
//!
//! While a mark is up the thread also watches for any key or button press
//! and takes the marks down on the first one ([`watch_presses`]).
//!
//! Talks to the server with `x11rb` on a thread of its own, apart from the
//! status panel's `winit` loop: `winit` offers neither window shapes nor
//! background pixmaps.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::{self, ConnectionExt as ShapeExt};
use x11rb::protocol::xinput::{self, ConnectionExt as XinputExt, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ColormapAlloc, ConnectionExt as XprotoExt, CreateGCAux,
    CreateWindowAux, ImageFormat, Rectangle, Screen, VisualClass, Visualid, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

use crate::marks::{paint, solid_rects, MarkCmd, Sprite, MARK_TIMEOUT};

/// Pixels at least this opaque are kept when there is no compositor.
const SOLID_ALPHA: u8 = 128;

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Start the thread that owns the windows. Fails when there is no X server
/// to connect to or it lacks the shape extension.
pub fn spawn() -> Result<(Sender<MarkCmd>, crate::marks::SizeFn), String> {
    if std::env::var_os("DISPLAY").is_none() {
        return Err("DISPLAY unset".into());
    }
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| format!("connect: {e}"))?;
    conn.shape_query_version()
        .map_err(|e| e.to_string())
        .and_then(|c| c.reply().map_err(|e| e.to_string()))
        .map_err(|e| format!("no shape extension: {e}"))?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("fono-marks-x11".into())
        .spawn(move || run(&conn, screen_num, &rx))
        .map_err(|e| format!("spawn fono-marks-x11 thread: {e}"))?;
    Ok((tx, std::sync::Arc::new(root_size)))
}

/// The root window's size, asked on a connection of its own: the drawing
/// thread blocks on its command channel and cannot answer.
fn root_size() -> Option<(f64, f64)> {
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    Some((f64::from(screen.width_in_pixels), f64::from(screen.height_in_pixels)))
}

/// How often, while a mark is up, the thread looks for a key or button
/// press that should take it down.
const WATCH_EVERY: Duration = Duration::from_millis(30);
/// Presses this soon after a mark goes up are not the user reacting to it.
const WATCH_GRACE: Duration = Duration::from_millis(300);
/// XInput's name for "every master device".
const ALL_MASTER_DEVICES: u16 = 1;

fn run(conn: &RustConnection, screen_num: usize, rx: &Receiver<MarkCmd>) {
    let font = crate::renderer::load_system_font();
    let root = conn.setup().roots[screen_num].root;
    let can_watch = conn.xinput_xi_query_version(2, 0).ok().and_then(|c| c.reply().ok()).is_some();
    let mut windows: Vec<Window> = Vec::new();
    // When the marks went up, while any are.
    let mut shown: Option<Instant> = None;
    loop {
        let wait = if shown.is_some() { WATCH_EVERY } else { Duration::from_secs(3600) };
        let cmd = match rx.recv_timeout(wait) {
            Ok(cmd) => cmd,
            Err(RecvTimeoutError::Disconnected) => MarkCmd::Shutdown,
            Err(RecvTimeoutError::Timeout) => {
                let Some(since) = shown else { continue };
                let pressed = pressed_since(conn, since);
                if !pressed && since.elapsed() < MARK_TIMEOUT {
                    continue;
                }
                MarkCmd::Clear
            }
        };
        destroy(conn, &mut windows);
        if shown.take().is_some() && can_watch {
            watch_presses(conn, root, false);
        }
        match cmd {
            MarkCmd::Show(marks) => {
                let screen = &conn.setup().roots[screen_num];
                let size = (u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels));
                let scale = scale_of(conn, screen);
                let surface = Surface::pick(conn, screen, screen_num);
                for mark in &marks {
                    let sprite = paint(mark, font.as_ref(), scale, size);
                    match put_up(conn, screen, &surface, &sprite) {
                        Ok(w) => windows.push(w),
                        Err(e) => tracing::warn!("marks(x11): could not show a mark: {e}"),
                    }
                }
                if !windows.is_empty() {
                    shown = Some(Instant::now());
                    if can_watch {
                        watch_presses(conn, root, true);
                    }
                }
            }
            MarkCmd::Clear => {}
            MarkCmd::Shutdown => {
                let _ = conn.flush();
                return;
            }
        }
        if conn.flush().is_err() {
            tracing::warn!("marks(x11): lost the X server");
            return;
        }
    }
}

/// Ask the server to tell this connection about key and button presses
/// anywhere, or to stop.
///
/// A mark has done its job once the user acts, and a press elsewhere means
/// they have moved on, so either takes it down. Raw events are used because
/// they reach a client that holds no grab and owns no focused window. They
/// are asked for only while a mark is up, and only the fact of a press is
/// used: which key or button is never looked at.
fn watch_presses(conn: &RustConnection, root: Window, on: bool) {
    let mask = if on {
        XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_TOUCH_BEGIN
    } else {
        XIEventMask::from(0u32)
    };
    let masks = [xinput::EventMask { deviceid: ALL_MASTER_DEVICES, mask: vec![mask] }];
    if let Err(e) = conn.xinput_xi_select_events(root, &masks) {
        tracing::debug!("marks(x11): cannot watch for presses: {e}");
    }
}

/// Whether a key or button went down since the marks were shown, reading
/// everything the server has sent. Presses inside the grace period are read
/// and dropped.
fn pressed_since(conn: &RustConnection, shown: Instant) -> bool {
    let mut pressed = false;
    while let Ok(Some(event)) = conn.poll_for_event() {
        pressed |= matches!(
            event,
            Event::XinputRawKeyPress(_)
                | Event::XinputRawButtonPress(_)
                | Event::XinputRawTouchBegin(_)
        );
    }
    pressed && shown.elapsed() >= WATCH_GRACE
}

fn destroy(conn: &RustConnection, windows: &mut Vec<Window>) {
    for w in windows.drain(..) {
        let _ = conn.destroy_window(w);
    }
}

/// How windows are made see-through on this screen right now.
struct Surface {
    visual: Visualid,
    depth: u8,
    /// A compositor is blending windows, and `visual` has an alpha channel.
    blended: bool,
}

impl Surface {
    fn pick(conn: &RustConnection, screen: &Screen, screen_num: usize) -> Self {
        let argb = screen.allowed_depths.iter().filter(|d| d.depth == 32).find_map(|d| {
            d.visuals.iter().find(|v| v.class == VisualClass::TRUE_COLOR).map(|v| v.visual_id)
        });
        match argb {
            Some(visual) if composited(conn, screen_num) => {
                Self { visual, depth: 32, blended: true }
            }
            _ => Self { visual: screen.root_visual, depth: screen.root_depth, blended: false },
        }
    }
}

/// Whether a compositing manager owns this screen, the way one announces
/// itself: by owning the `_NET_WM_CM_Sn` selection.
fn composited(conn: &RustConnection, screen_num: usize) -> bool {
    let name = format!("_NET_WM_CM_S{screen_num}");
    conn.intern_atom(false, name.as_bytes())
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|a| conn.get_selection_owner(a.atom).ok())
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.owner != x11rb::NONE)
}

/// 1.0 at 96 dpi. Desktops set the size they want things drawn at in the
/// `Xft.dpi` resource and leave the server's own figure alone.
fn scale_of(conn: &RustConnection, screen: &Screen) -> f32 {
    let resources = conn
        .get_property(false, screen.root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 1 << 16)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| String::from_utf8_lossy(&r.value).into_owned())
        .unwrap_or_default();
    xft_scale(&resources)
}

fn xft_scale(resources: &str) -> f32 {
    resources
        .lines()
        .find_map(|l| l.strip_prefix("Xft.dpi:"))
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|dpi| (48.0..=480.0).contains(dpi))
        .map_or(1.0, |dpi| dpi / 96.0)
}

/// The bytes the server wants for a sprite: BGRA, four per pixel, at either
/// depth. Blended, the premultiplied pixels go as they are. Unblended, a
/// pixel that survives the cut is shown at full strength, so its colour is
/// divided back out of the alpha it was multiplied by.
fn image_bytes(sprite: &Sprite, blended: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(sprite.pixels.len() * 4);
    for &px in &sprite.pixels {
        let a = px >> 24;
        let px = if blended || a == 0 || a == 255 {
            px
        } else {
            let un = |c: u32| (c * 255 / a).min(255);
            (un((px >> 16) & 0xFF) << 16) | (un((px >> 8) & 0xFF) << 8) | un(px & 0xFF)
        };
        out.extend_from_slice(&px.to_le_bytes());
    }
    out
}

fn put_up(
    conn: &RustConnection,
    screen: &Screen,
    surface: &Surface,
    sprite: &Sprite,
) -> Res<Window> {
    let (w, h) = (u16::try_from(sprite.width)?, u16::try_from(sprite.height)?);
    let (x, y) = (i16::try_from(sprite.x)?, i16::try_from(sprite.y)?);
    let win = conn.generate_id()?;
    let colormap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, screen.root, surface.visual)?;
    // A border pixel and a colormap must be given whenever the depth differs
    // from the parent's, or the server refuses the window.
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .border_pixel(0)
        .background_pixel(0)
        .colormap(colormap);
    conn.create_window(
        surface.depth,
        win,
        screen.root,
        x,
        y,
        w,
        h,
        0,
        WindowClass::INPUT_OUTPUT,
        surface.visual,
        &aux,
    )?;
    conn.free_colormap(colormap)?;
    conn.change_property8(
        x11rb::protocol::xproto::PropMode::REPLACE,
        win,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"Fono mark",
    )?;

    // Nothing here can be clicked.
    conn.shape_rectangles(
        shape::SO::SET,
        shape::SK::INPUT,
        ClipOrdering::UNSORTED,
        win,
        0,
        0,
        &[],
    )?;
    // The window is only as large as what is drawn. Blended, that trims the
    // empty corners; unblended, it is what makes the window see-through.
    let rects: Vec<Rectangle> = solid_rects(sprite, if surface.blended { 1 } else { SOLID_ALPHA })
        .into_iter()
        .map(|(x, y, width, height)| Rectangle { x, y, width, height })
        .collect();
    conn.shape_rectangles(
        shape::SO::SET,
        shape::SK::BOUNDING,
        ClipOrdering::UNSORTED,
        win,
        0,
        0,
        &rects,
    )?;

    let pixmap = conn.generate_id()?;
    conn.create_pixmap(surface.depth, pixmap, win, w, h)?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, pixmap, &CreateGCAux::new())?;
    let bytes = image_bytes(sprite, surface.blended);
    // A request has a size limit; send as many whole rows as fit in one.
    let row = usize::from(w) * 4;
    let rows_per = ((conn.maximum_request_bytes().saturating_sub(64)) / row).max(1);
    for (i, chunk) in bytes.chunks(rows_per * row).enumerate() {
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            gc,
            w,
            u16::try_from(chunk.len() / row)?,
            0,
            i16::try_from(i * rows_per)?,
            0,
            surface.depth,
            chunk,
        )?;
    }
    conn.free_gc(gc)?;
    conn.change_window_attributes(
        win,
        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixmap(pixmap),
    )?;
    conn.free_pixmap(pixmap)?;
    conn.map_window(win)?;
    Ok(win)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_follows_xft_dpi() {
        assert!((xft_scale("Xft.dpi:\t192\nXft.antialias: 1\n") - 2.0).abs() < 1e-6);
        assert!((xft_scale("Xft.antialias: 1\nXft.dpi: 144\n") - 1.5).abs() < 1e-6);
        assert!((xft_scale("") - 1.0).abs() < 1e-6);
        assert!((xft_scale("Xft.dpi: banana\n") - 1.0).abs() < 1e-6);
        assert!((xft_scale("Xft.dpi: 0\n") - 1.0).abs() < 1e-6);
    }

    /// Puts a real window up, so it needs an X server: run with
    /// `FONO_TEST_X11_MARKS=1` and `DISPLAY` set (an `Xvfb` will do).
    #[test]
    fn a_mark_window_takes_no_clicks_and_is_cut_to_its_drawing() {
        if std::env::var_os("FONO_TEST_X11_MARKS").is_none() {
            return;
        }
        let (conn, screen_num) = x11rb::connect(None).expect("an X server");
        let screen = &conn.setup().roots[screen_num];
        let surface = Surface::pick(&conn, screen, screen_num);
        let sprite = paint(&crate::marks::Mark::at(300, 200), None, 1.0, (1920, 1200));
        let win = put_up(&conn, screen, &surface, &sprite).expect("window");
        conn.flush().unwrap();

        let input = conn.shape_get_rectangles(win, shape::SK::INPUT).unwrap().reply().unwrap();
        assert!(input.rectangles.is_empty(), "a click would land on the mark");
        let bounding =
            conn.shape_get_rectangles(win, shape::SK::BOUNDING).unwrap().reply().unwrap();
        assert!(!bounding.rectangles.is_empty());
        // The middle of the ring is not part of the window at all.
        let (cx, cy) = (300 - sprite.x, 200 - sprite.y);
        let covers = |r: &Rectangle| {
            (i32::from(r.x)..i32::from(r.x) + i32::from(r.width)).contains(&cx)
                && (i32::from(r.y)..i32::from(r.y) + i32::from(r.height)).contains(&cy)
        };
        assert!(!bounding.rectangles.iter().any(covers), "the ring's middle is covered");
        let geom = conn.get_geometry(win).unwrap().reply().unwrap();
        assert_eq!((i32::from(geom.x), i32::from(geom.y)), (sprite.x, sprite.y));
        let attrs = conn.get_window_attributes(win).unwrap().reply().unwrap();
        assert!(attrs.override_redirect);
        conn.destroy_window(win).unwrap();
    }

    /// Same conditions as the test above. Presses are faked with XTEST.
    #[test]
    fn a_key_or_button_press_takes_the_marks_down() {
        use x11rb::protocol::xtest::ConnectionExt as _;
        if std::env::var_os("FONO_TEST_X11_MARKS").is_none() {
            return;
        }
        let (conn, screen_num) = x11rb::connect(None).expect("an X server");
        let root = conn.setup().roots[screen_num].root;
        let up = || {
            let tree = conn.query_tree(root).unwrap().reply().unwrap();
            tree.children
                .iter()
                .filter(|w| {
                    conn.get_property(false, **w, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 64)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .is_some_and(|r| r.value == b"Fono mark")
                })
                .count()
        };
        let sleep = |ms| std::thread::sleep(Duration::from_millis(ms));
        let (tx, _) = spawn().expect("a mark layer");
        let keycode = conn.setup().min_keycode + 30;
        // (event type, detail): a key press, then a button press.
        for (kind, detail) in [(2u8, keycode), (4u8, 1u8)] {
            tx.send(MarkCmd::Show(vec![crate::marks::Mark::at(300, 200)])).unwrap();
            sleep(150);
            assert_eq!(up(), 1, "the mark did not go up");
            // Inside the grace period: not the user reacting to the mark.
            conn.xtest_fake_input(kind, detail, 0, root, 0, 0, 0).unwrap();
            conn.xtest_fake_input(kind + 1, detail, 0, root, 0, 0, 0).unwrap();
            conn.flush().unwrap();
            sleep(100);
            assert_eq!(up(), 1, "a press in the grace period took the mark down");
            sleep(500);
            assert_eq!(up(), 1, "the mark went down with nothing pressed");
            conn.xtest_fake_input(kind, detail, 0, root, 0, 0, 0).unwrap();
            conn.xtest_fake_input(kind + 1, detail, 0, root, 0, 0, 0).unwrap();
            conn.flush().unwrap();
            sleep(200);
            assert_eq!(up(), 0, "a press of kind {kind} left the mark up");
        }
        tx.send(MarkCmd::Shutdown).unwrap();
    }

    #[test]
    fn unblended_pixels_get_their_full_colour_back() {
        // Half-opaque pure red, premultiplied: 0x80 alpha, 0x80 red.
        let sprite =
            Sprite { x: 0, y: 0, width: 2, height: 1, pixels: vec![0x8080_0000, 0xFF12_3456] };
        let blended = image_bytes(&sprite, true);
        assert_eq!(&blended[..4], &0x8080_0000u32.to_le_bytes());
        let cut = image_bytes(&sprite, false);
        assert_eq!(cut[2], 0xFF, "red restored to full strength");
        assert_eq!(&cut[4..], &0xFF12_3456u32.to_le_bytes(), "solid pixels are untouched");
    }
}
