// SPDX-License-Identifier: GPL-3.0-only
//! Marks drawn over the screen to show the user where something is.
//!
//! A mark is a ring around a point, an outline around a control, or a line
//! under some text, with an optional label beside it and an optional step
//! number. It sits above every window, takes no clicks and no focus, and
//! covers nothing of what it points at: the ring and the outline are hollow
//! and the line sits below.
//!
//! This module is the drawing and the handle. Each mark is painted into a
//! small picture of its own ([`Sprite`]), already placed on the screen, so a
//! backend only has to put pictures up; it never draws. Backends: X11, which
//! also serves GNOME and other Wayland desktops through Xwayland
//! ([`crate::backends::marks_x11`]), macOS ([`crate::backends::marks_macos`])
//! and Windows (`backends::marks_windows`).

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use crate::renderer::{blend, draw_line, fill_round_rect};

/// How long marks stay up when nothing clears them.
pub const MARK_TIMEOUT: Duration = Duration::from_secs(10);

const RING_RADIUS: f32 = 22.0;
const RING_STROKE: f32 = 4.0;
/// Dark edge on both sides of the ring, so it shows on any background.
const RING_EDGE: f32 = 1.5;
const LABEL_FONT_PX: f32 = 15.0;
const LABEL_PAD_X: f32 = 10.0;
const LABEL_PAD_Y: f32 = 6.0;
const LABEL_GAP: f32 = 8.0;
const BADGE_RADIUS: f32 = 10.0;
const BADGE_FONT_PX: f32 = 13.0;
/// A label longer than this is cut with an ellipsis.
const LABEL_MAX_CHARS: usize = 48;

/// Space between a control and the outline drawn around it.
const BOX_PAD: f32 = 4.0;
const BOX_STROKE: f32 = 3.0;
const BOX_CORNER: f32 = 6.0;
/// Space between text and the line drawn under it.
const LINE_GAP: f32 = 2.0;
const LINE_STROKE: f32 = 3.0;
/// A box or line narrower or lower than this is drawn as a ring instead:
/// it is a point, whatever it was called.
const MIN_EXTENT: u32 = 6;

const ACCENT: u32 = 0xFFFF_2D6F;
const EDGE: u32 = 0xE010_1014;
const PILL: u32 = 0xF016_161A;
const TEXT: u32 = 0xFFFF_FFFF;

/// What is drawn at a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    /// A ring around the point. For small things: buttons, icons, boxes to
    /// tick.
    #[default]
    Ring,
    /// An outline around a control `width` by `height` pixels, centred on
    /// the point. For wide things: text fields, menu rows, list items.
    Box { width: u32, height: u32 },
    /// A line `width` pixels long under text `height` pixels high, centred
    /// on the point. For a word or a phrase, where an outline would cut
    /// through its neighbours.
    Underline { width: u32, height: u32 },
}

/// One place to point at, in screen pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The middle of what is pointed at.
    pub x: i32,
    pub y: i32,
    pub shape: Shape,
    /// A few words shown beside the ring.
    pub label: Option<String>,
    /// Shown in a small disc on the ring, for "first this, then that".
    pub step: Option<u8>,
}

impl Mark {
    pub const fn at(x: i32, y: i32) -> Self {
        Self { x, y, shape: Shape::Ring, label: None, step: None }
    }

    /// Draw `shape` here instead of a ring. One too small to be an outline
    /// or a line stays a ring.
    #[must_use]
    pub const fn shaped(mut self, shape: Shape) -> Self {
        self.shape = match shape {
            Shape::Box { width, height } if width < MIN_EXTENT || height < MIN_EXTENT => {
                Shape::Ring
            }
            Shape::Underline { width, .. } if width < MIN_EXTENT => Shape::Ring,
            other => other,
        };
        self
    }

    #[must_use]
    pub fn labelled(mut self, label: impl Into<String>) -> Self {
        let label: String = label.into();
        let label = label.trim();
        self.label = (!label.is_empty()).then(|| label.to_string());
        self
    }

    #[must_use]
    pub const fn step(mut self, n: u8) -> Self {
        self.step = Some(n);
        self
    }
}

/// A painted mark: premultiplied ARGB pixels and where on the screen their
/// top-left corner goes.
#[derive(Debug, Clone)]
pub struct Sprite {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

fn text_width(font: &ab_glyph::FontArc, text: &str, size_px: f32) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    let scaled = font.as_scaled(size_px);
    text.chars().map(|c| scaled.h_advance(font.glyph_id(c))).sum()
}

fn shorten(label: &str) -> String {
    if label.chars().count() <= LABEL_MAX_CHARS {
        return label.to_string();
    }
    let mut s: String = label.chars().take(LABEL_MAX_CHARS - 1).collect();
    s.push('…');
    s
}

/// How much of a pixel at distance `d` from a circle's centre a band between
/// radii `inner` and `outer` covers, with edges one pixel soft.
fn band_coverage(d: f32, inner: f32, outer: f32) -> f32 {
    ((d - inner + 0.5).clamp(0.0, 1.0)) * ((outer - d + 0.5).clamp(0.0, 1.0))
}

fn stroke_ring(buf: &mut [u32], w: u32, h: u32, c: (f32, f32), inner: f32, outer: f32, color: u32) {
    let (cx, cy) = c;
    let x0 = (cx - outer - 1.0).floor().max(0.0) as u32;
    let x1 = ((cx + outer + 2.0) as u32).min(w);
    let y0 = (cy - outer - 1.0).floor().max(0.0) as u32;
    let y1 = ((cy + outer + 2.0) as u32).min(h);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let cov = band_coverage(d, inner, outer);
            if cov > 0.0 {
                let slot = &mut buf[(y * w + x) as usize];
                *slot = blend(*slot, color, (cov * 255.0) as u8);
            }
        }
    }
}

/// Stroke the edge of a rounded rectangle centred on `c` with half-sizes
/// `half` and corner radius `corner`, as a band from `inner` to `outer`
/// pixels outside that edge (negative is inside).
#[allow(clippy::too_many_arguments, clippy::many_single_char_names)]
fn stroke_round_rect(
    buf: &mut [u32],
    w: u32,
    h: u32,
    c: (f32, f32),
    half: (f32, f32),
    corner: f32,
    inner: f32,
    outer: f32,
    color: u32,
) {
    let corner = corner.min(half.0).min(half.1).max(0.0);
    let reach = outer.max(0.0) + 1.0;
    let x0 = (c.0 - half.0 - reach).floor().max(0.0) as u32;
    let x1 = ((c.0 + half.0 + reach + 1.0).max(0.0) as u32).min(w);
    let y0 = (c.1 - half.1 - reach).floor().max(0.0) as u32;
    let y1 = ((c.1 + half.1 + reach + 1.0).max(0.0) as u32).min(h);
    // Rows and columns well inside the rectangle hold nothing; skip them so
    // a large outline costs its edge, not its area.
    let deep = -inner.min(0.0) + 2.0;
    for y in y0..y1 {
        let dy = (y as f32 + 0.5 - c.1).abs() - (half.1 - corner);
        let row_deep = dy < -(corner + deep);
        let mut x = x0;
        while x < x1 {
            let dx = (x as f32 + 0.5 - c.0).abs() - (half.0 - corner);
            if row_deep && dx < -(corner + deep) {
                // Jump to the mirror column on the far side of the middle.
                let skip_to = (2.0f32.mul_add(c.0, -(x as f32)) - 1.0).floor().max(x as f32 + 1.0);
                x = (skip_to as u32).min(x1);
                continue;
            }
            // Distance outside the rounded edge; negative inside.
            let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner;
            let cov = band_coverage(d, inner, outer);
            if cov > 0.0 {
                let slot = &mut buf[(y * w + x) as usize];
                *slot = blend(*slot, color, (cov * 255.0) as u8);
            }
            x += 1;
        }
    }
}

/// Paint one mark for a screen of `screen` pixels. `font` absent means no
/// label and no step number, only the shape. `scale` is 1.0 at 96 dpi.
///
/// The label goes under the shape, or above it when there is no room below,
/// and is pushed sideways to stay on the screen. The shape itself is never
/// moved: it is the part that has to be in the right place.
#[allow(clippy::too_many_lines)]
pub fn paint(
    mark: &Mark,
    font: Option<&ab_glyph::FontArc>,
    scale: f32,
    screen: (u32, u32),
) -> Sprite {
    let s = scale.max(0.5);
    let edge = RING_EDGE * s;
    let badge_r = BADGE_RADIUS * s;
    let (mx, my) = (mark.x as f32, mark.y as f32);
    let (sw, sh) = (screen.0 as f32, screen.1 as f32);

    // How far the drawing reaches from the point: left and right, up, down.
    // And where a step number sits, relative to the point.
    let (reach_x, reach_up, reach_down, badge_at) = match mark.shape {
        Shape::Ring => {
            let outer = (RING_RADIUS + RING_STROKE / 2.0).mul_add(s, edge);
            let off = RING_RADIUS * s * std::f32::consts::FRAC_1_SQRT_2;
            (outer, outer, outer, (off, -off))
        }
        Shape::Box { width, height } => {
            let grow = (BOX_PAD + BOX_STROKE).mul_add(s, edge);
            let (hx, hy) = (width as f32 / 2.0 + grow, height as f32 / 2.0 + grow);
            (hx, hy, hy, (hx - grow / 2.0, -(hy - grow / 2.0)))
        }
        Shape::Underline { width, height } => {
            let below = (LINE_GAP + LINE_STROKE).mul_add(s, height as f32 / 2.0) + edge;
            let hx = width as f32 / 2.0 + edge;
            (hx, 0.0, below, (hx, below - LINE_STROKE * s / 2.0))
        }
    };
    let badge = if mark.step.is_some() { badge_r + 1.0 } else { 0.0 };

    let label = font.zip(mark.label.as_deref()).map(|(f, l)| {
        let text = shorten(l);
        let size = LABEL_FONT_PX * s;
        let w = LABEL_PAD_X.mul_add(2.0 * s, text_width(f, &text, size)).ceil();
        let h = LABEL_PAD_Y.mul_add(2.0 * s, size).ceil();
        (f, text, size, w, h)
    });
    // Where the label's box goes, in screen pixels.
    let label_box = label.as_ref().map(|(_, _, _, w, h)| {
        let gap = LABEL_GAP * s;
        let below = my + reach_down + gap;
        let above = my - reach_up - gap - h;
        let top = if below + h <= sh || above < 0.0 { below } else { above };
        let left = (mx - w / 2.0).min(sw - w).max(0.0);
        (left.floor(), top.floor(), *w, *h)
    });

    let mut x0 = (mx - reach_x - 1.0).min(mx + badge_at.0 - badge);
    let mut y0 = (my - reach_up - 1.0).min(my + badge_at.1 - badge);
    let mut x1 = (mx + reach_x + 1.0).max(mx + badge_at.0 + badge);
    let mut y1 = (my + reach_down + 1.0).max(my + badge_at.1 + badge);
    if let Some((lx, ly, lw, lh)) = label_box {
        x0 = x0.min(lx);
        y0 = y0.min(ly);
        x1 = x1.max(lx + lw);
        y1 = y1.max(ly + lh);
    }
    // A shape may run off the screen; the picture need not follow it.
    let (x0, y0) = ((x0.floor() as i32).max(-64), (y0.floor() as i32).max(-64));
    let x1 = (x1.ceil() as i32).min(screen.0 as i32 + 64);
    let y1 = (y1.ceil() as i32).min(screen.1 as i32 + 64);
    let width = (x1 - x0).max(1) as u32;
    let height = (y1 - y0).max(1) as u32;
    let mut pixels = vec![0u32; (width * height) as usize];
    let centre = (mx - x0 as f32, my - y0 as f32);

    match mark.shape {
        Shape::Ring => {
            let (r, half) = (RING_RADIUS * s, RING_STROKE * s / 2.0);
            let px = &mut pixels;
            stroke_ring(px, width, height, centre, r - half - edge, r + half + edge, EDGE);
            stroke_ring(px, width, height, centre, r - half, r + half, ACCENT);
        }
        Shape::Box { width: bw, height: bh } => {
            let (pad, t) = (BOX_PAD * s, BOX_STROKE * s);
            let half = (bw as f32 / 2.0, bh as f32 / 2.0);
            let corner = BOX_CORNER * s;
            let px = &mut pixels;
            stroke_round_rect(
                px,
                width,
                height,
                centre,
                half,
                corner,
                pad - edge,
                pad + t + edge,
                EDGE,
            );
            stroke_round_rect(px, width, height, centre, half, corner, pad, pad + t, ACCENT);
        }
        Shape::Underline { width: lw, height: lh } => {
            let t = LINE_STROKE * s;
            let top = LINE_GAP.mul_add(s, centre.1 + lh as f32 / 2.0);
            let (l, r) = (centre.0 - lw as f32 / 2.0, centre.0 + lw as f32 / 2.0);
            let px = &mut pixels;
            fill_round_rect(
                px,
                width,
                height,
                (l - edge, top - edge, r + edge, top + t + edge),
                t,
                EDGE,
            );
            fill_round_rect(px, width, height, (l, top, r, top + t), t / 2.0, ACCENT);
        }
    }

    if let (Some(f), Some(n)) = (font, mark.step) {
        let (bx, by) = (centre.0 + badge_at.0, centre.1 + badge_at.1);
        stroke_ring(&mut pixels, width, height, (bx, by), -1.0, badge_r, EDGE);
        stroke_ring(&mut pixels, width, height, (bx, by), -1.0, badge_r - edge, ACCENT);
        let digits = n.to_string();
        let size = BADGE_FONT_PX * s;
        let tw = text_width(f, &digits, size);
        let base = size.mul_add(0.36, by);
        draw_line(&mut pixels, width, height, f, &digits, TEXT, size, bx - tw / 2.0, base);
    }

    if let (Some((f, text, size, _, _)), Some((lx, ly, lw, lh))) = (label, label_box) {
        let (px, py) = (lx - x0 as f32, ly - y0 as f32);
        fill_round_rect(&mut pixels, width, height, (px, py, px + lw, py + lh), 6.0 * s, PILL);
        let baseline = size.mul_add(0.80, LABEL_PAD_Y.mul_add(s, py));
        let left = LABEL_PAD_X.mul_add(s, px);
        draw_line(&mut pixels, width, height, f, &text, TEXT, size, left, baseline);
    }

    Sprite { x: x0, y: y0, width, height, pixels }
}

/// The parts of a sprite that are at least `min_alpha` opaque, as rectangles
/// `(x, y, width, height)`.
///
/// A window on a desktop with no compositor cannot be see-through, but it
/// can be any shape. These rectangles are that shape: one per run of solid
/// pixels in a row, with identical runs on consecutive rows joined.
pub fn solid_rects(sprite: &Sprite, min_alpha: u8) -> Vec<(i16, i16, u16, u16)> {
    let (w, h) = (sprite.width as usize, sprite.height as usize);
    let mut out: Vec<(i16, i16, u16, u16)> = Vec::new();
    // Runs of the previous row, each with its index in `out`, so an identical
    // run directly below can extend it instead of adding a rectangle.
    let mut above: Vec<(usize, usize, usize)> = Vec::new();
    for y in 0..h {
        let row = &sprite.pixels[y * w..(y + 1) * w];
        let mut here: Vec<(usize, usize, usize)> = Vec::new();
        let mut x = 0;
        while x < w {
            if (row[x] >> 24) as u8 >= min_alpha && min_alpha > 0 {
                let start = x;
                while x < w && (row[x] >> 24) as u8 >= min_alpha {
                    x += 1;
                }
                let joined =
                    above.iter().find(|(s, e, _)| *s == start && *e == x).map(|&(_, _, i)| i);
                let idx = if let Some(i) = joined {
                    out[i].3 += 1;
                    i
                } else {
                    out.push((start as i16, y as i16, (x - start) as u16, 1));
                    out.len() - 1
                };
                here.push((start, x, idx));
            } else {
                x += 1;
            }
        }
        above = here;
    }
    out
}

/// What the layer is asked to do.
#[derive(Debug)]
pub enum MarkCmd {
    /// Replace whatever is shown with these.
    Show(Vec<Mark>),
    Clear,
    Shutdown,
}

/// Asks a backend for the size of the screen it draws on, in its own units.
pub(crate) type SizeFn = Arc<dyn Fn() -> Option<(f64, f64)> + Send + Sync>;

/// The layer marks are drawn on. Cheap to clone; every clone drives the same
/// layer. Marks clear themselves after [`MARK_TIMEOUT`], or sooner on the
/// first key or button press anywhere where the backend can see one (X11,
/// Windows).
#[derive(Clone)]
pub struct MarkLayer {
    tx: Sender<MarkCmd>,
    size: SizeFn,
}

impl MarkLayer {
    /// Start the layer, or `None` where marks cannot be drawn: no display, a
    /// Wayland session without Xwayland, macOS outside the daemon (no AppKit
    /// main thread), or an OS with no backend yet.
    #[allow(unreachable_code)] // Windows always has a layer
    pub fn spawn() -> Option<Self> {
        #[cfg(all(feature = "backend-x11", target_os = "linux"))]
        {
            match crate::backends::marks_x11::spawn() {
                Ok((tx, size)) => return Some(Self { tx, size }),
                Err(e) => tracing::debug!("marks: no X11 layer: {e}"),
            }
        }
        #[cfg(all(feature = "backend-macos", target_os = "macos"))]
        {
            match crate::backends::marks_macos::spawn() {
                Ok((tx, size)) => return Some(Self { tx, size }),
                Err(e) => tracing::debug!("marks: no macOS layer: {e}"),
            }
        }
        #[cfg(all(feature = "backend-windows", target_os = "windows"))]
        {
            let (tx, size) = crate::backends::marks_windows::spawn();
            return Some(Self { tx, size });
        }
        None
    }

    /// The size of the screen marks are placed on, in the units a [`Mark`]'s
    /// position is given in: X11 root pixels (through Xwayland, the Wayland
    /// compositor's logical pixels), macOS points of the main display,
    /// Windows physical pixels of the primary monitor.
    pub fn screen_size(&self) -> Option<(f64, f64)> {
        (self.size)()
    }

    /// Show these marks, replacing any already up.
    pub fn show(&self, marks: Vec<Mark>) {
        let _ = self.tx.send(MarkCmd::Show(marks));
    }

    pub fn clear(&self) {
        let _ = self.tx.send(MarkCmd::Clear);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(MarkCmd::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (u32, u32) = (1920, 1200);

    fn alpha_at(s: &Sprite, screen_x: i32, screen_y: i32) -> u8 {
        let (x, y) = (screen_x - s.x, screen_y - s.y);
        if x < 0 || y < 0 || x >= s.width as i32 || y >= s.height as i32 {
            return 0;
        }
        (s.pixels[(y as u32 * s.width + x as u32) as usize] >> 24) as u8
    }

    #[test]
    fn the_ring_is_centred_on_the_point_and_hollow() {
        let s = paint(&Mark::at(500, 400), None, 1.0, SCREEN);
        assert_eq!(alpha_at(&s, 500, 400), 0, "the middle must stay clear");
        assert_eq!(alpha_at(&s, 510, 405), 0, "and so must the area around it");
        for (dx, dy) in [(22, 0), (-22, 0), (0, 22), (0, -22)] {
            assert!(alpha_at(&s, 500 + dx, 400 + dy) > 200, "ring missing at {dx},{dy}");
        }
        assert_eq!(alpha_at(&s, 500 + 30, 400), 0, "nothing outside the ring");
    }

    #[test]
    fn a_ring_at_the_corner_of_the_screen_is_not_moved() {
        // Part of it falls off the screen; the centre stays where it was asked.
        let s = paint(&Mark::at(0, 0), None, 1.0, SCREEN);
        assert!(s.x < 0 && s.y < 0);
        assert!(alpha_at(&s, 22, 0) > 200);
        assert_eq!(alpha_at(&s, 0, 0), 0);
    }

    #[test]
    fn scale_grows_the_ring() {
        let one = paint(&Mark::at(500, 400), None, 1.0, SCREEN);
        let two = paint(&Mark::at(500, 400), None, 2.0, SCREEN);
        assert!(two.width > one.width * 3 / 2);
        assert!(alpha_at(&two, 500 + 44, 400) > 200);
        assert_eq!(alpha_at(&two, 500 + 22, 400), 0);
    }

    #[test]
    fn an_outline_goes_round_the_control_and_covers_none_of_it() {
        // A 300 by 40 text field centred on 800, 500.
        let m = Mark::at(800, 500).shaped(Shape::Box { width: 300, height: 40 });
        let s = paint(&m, None, 1.0, SCREEN);
        for y in 481..520 {
            for x in 651..950 {
                assert_eq!(alpha_at(&s, x, y), 0, "the field is covered at {x},{y}");
            }
        }
        // The stroke sits just outside each edge, at its middle.
        for (x, y) in [(800, 500 - 20 - 6), (800, 500 + 20 + 5), (650 - 6, 500), (950 + 5, 500)] {
            assert!(alpha_at(&s, x, y) > 200, "no outline at {x},{y}");
        }
        assert_eq!(alpha_at(&s, 800, 500 + 40), 0, "nothing beyond the outline");
    }

    #[test]
    fn a_line_goes_under_the_text_and_is_as_long_as_it() {
        // A word 120 wide and 18 high centred on 400, 300: rows 291 to 308.
        let m = Mark::at(400, 300).shaped(Shape::Underline { width: 120, height: 18 });
        let s = paint(&m, None, 1.0, SCREEN);
        for y in 291..309 {
            for x in 340..460 {
                assert_eq!(alpha_at(&s, x, y), 0, "the text is covered at {x},{y}");
            }
        }
        for x in [345, 400, 455] {
            assert!(alpha_at(&s, x, 312) > 200, "no line under x={x}");
        }
        assert_eq!(alpha_at(&s, 330, 312), 0, "the line runs past the word");
        assert_eq!(alpha_at(&s, 400, 325), 0);
    }

    #[test]
    fn a_shape_too_small_to_draw_is_a_ring() {
        let m = Mark::at(1, 1).shaped(Shape::Box { width: 3, height: 40 });
        assert_eq!(m.shape, Shape::Ring);
        let m = Mark::at(1, 1).shaped(Shape::Underline { width: 2, height: 10 });
        assert_eq!(m.shape, Shape::Ring);
        let m = Mark::at(1, 1).shaped(Shape::Box { width: 30, height: 30 });
        assert_eq!(m.shape, Shape::Box { width: 30, height: 30 });
    }

    #[test]
    fn an_outline_larger_than_the_screen_does_not_make_a_huge_picture() {
        let m = Mark::at(960, 600).shaped(Shape::Box { width: 9000, height: 9000 });
        let s = paint(&m, None, 1.0, SCREEN);
        assert!(s.width <= 1920 + 128 && s.height <= 1200 + 128);
    }

    #[test]
    fn solid_rects_cover_exactly_the_solid_pixels() {
        let s = paint(&Mark::at(100, 100), None, 1.0, SCREEN);
        let rects = solid_rects(&s, 128);
        let mut covered = vec![false; s.pixels.len()];
        for (x, y, w, h) in &rects {
            for yy in *y..*y + *h as i16 {
                for xx in *x..*x + *w as i16 {
                    let i = yy as usize * s.width as usize + xx as usize;
                    assert!(!covered[i], "rectangles overlap at {xx},{yy}");
                    covered[i] = true;
                }
            }
        }
        for (i, px) in s.pixels.iter().enumerate() {
            assert_eq!(covered[i], (px >> 24) as u8 >= 128, "pixel {i}");
        }
        assert!(rects.len() < s.height as usize * 2, "rows were not joined: {}", rects.len());
    }

    #[test]
    fn a_block_of_identical_rows_is_one_rectangle() {
        let mut pixels = vec![0u32; 10 * 6];
        for y in 1..5 {
            for x in 2..7 {
                pixels[y * 10 + x] = 0xFF00_0000;
            }
        }
        let s = Sprite { x: 0, y: 0, width: 10, height: 6, pixels };
        assert_eq!(solid_rects(&s, 1), vec![(2, 1, 5, 4)]);
    }

    #[test]
    fn a_blank_label_is_no_label() {
        assert_eq!(Mark::at(1, 1).labelled("   ").label, None);
        assert_eq!(Mark::at(1, 1).labelled(" Bold ").label.as_deref(), Some("Bold"));
    }

    #[test]
    fn a_long_label_is_cut() {
        let cut = shorten(&"x".repeat(200));
        assert_eq!(cut.chars().count(), LABEL_MAX_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(shorten("Bold"), "Bold");
    }

    /// Needs a font, so it only runs where one is installed.
    #[test]
    fn a_label_stays_on_the_screen() {
        let Some(font) = crate::renderer::load_system_font() else { return };
        let label = "Page Layout";
        for (x, y) in [(5, 5), (1915, 5), (5, 1195), (1915, 1195), (960, 600)] {
            let s = paint(&Mark::at(x, y).labelled(label), Some(&font), 1.0, SCREEN);
            let plain = paint(&Mark::at(x, y), Some(&font), 1.0, SCREEN);
            assert!(s.width > plain.width || s.height > plain.height, "no label at {x},{y}");
            // Everything beyond the plain ring's box is label, and must be on screen.
            for yy in 0..s.height as i32 {
                for xx in 0..s.width as i32 {
                    let (sx, sy) = (s.x + xx, s.y + yy);
                    let in_ring = sx >= plain.x
                        && sx < plain.x + plain.width as i32
                        && sy >= plain.y
                        && sy < plain.y + plain.height as i32;
                    if !in_ring && alpha_at(&s, sx, sy) > 0 {
                        assert!(
                            (0..1920).contains(&sx) && (0..1200).contains(&sy),
                            "label pixel off screen at {sx},{sy} for mark {x},{y}"
                        );
                    }
                }
            }
            assert_eq!(alpha_at(&s, x, y), 0, "the label covers the point at {x},{y}");
        }
    }
}
