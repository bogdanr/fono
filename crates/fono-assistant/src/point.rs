// SPDX-License-Identifier: GPL-3.0-only
//! The `point` tool: the model marks a place on the user's screen.
//!
//! Offered only straight after a screenshot, about that screenshot, and only
//! to a model whose way of writing positions is known
//! ([`fono_core::provider_catalog::PointCoords`]). The model answers in the
//! image's terms; this module turns that into fractions of the part of the
//! screen the capture recorded ([`CaptureArea`]). Drawing is the caller's business
//! ([`PointTool::mark`]) — nothing here knows what a mark looks like.
//!
//! Fono only draws. It does not click, so a wrong position costs the user a
//! glance, not an action.

use std::sync::Arc;

use fono_core::provider_catalog::PointCoords;
use fono_core::screen_capture::{CaptureArea, CapturedImage};
use serde_json::{json, Value};

pub const POINT_TOOL: &str = "point";

/// What to draw at a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointShape {
    /// A ring around the middle of the thing.
    #[default]
    Ring,
    /// An outline around all of it.
    Box,
    /// A line under it.
    Underline,
}

/// A thing on the screen to mark.
///
/// Its edges are fractions of the captured area (0.0 the left or top edge,
/// 1.0 the right or bottom), not pixels: only the layer that draws knows its
/// own screen size, which on macOS is in points and on Wayland in the
/// compositor's logical pixels. [`ScreenPoint::place`] turns them into that.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenPoint {
    pub area: CaptureArea,
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub shape: PointShape,
    /// A few words to show beside the mark.
    pub label: Option<String>,
}

impl ScreenPoint {
    /// Its middle and size in the drawing layer's units, given that layer's
    /// screen size. A rectangle the capture recorded is already in screen
    /// pixels and ignores `screen`; the whole screen is scaled to it.
    pub fn place(&self, screen: (f64, f64)) -> (i32, i32, u32, u32) {
        let (x, y, w, h) = match self.area {
            CaptureArea::Rect(r) => {
                (f64::from(r.x), f64::from(r.y), f64::from(r.width), f64::from(r.height))
            }
            CaptureArea::Screen => (0.0, 0.0, screen.0, screen.1),
        };
        let (x0, y0) = (self.left.mul_add(w, x), self.top.mul_add(h, y));
        let (x1, y1) = (self.right.mul_add(w, x), self.bottom.mul_add(h, y));
        (
            f64::midpoint(x0, x1).round() as i32,
            f64::midpoint(y0, y1).round() as i32,
            (x1 - x0).abs().round() as u32,
            (y1 - y0).abs().round() as u32,
        )
    }
}

/// Draws a mark. An `Err` is a sentence for the model to pass on.
pub type MarkFn = Arc<dyn Fn(ScreenPoint) -> Result<(), String> + Send + Sync>;

/// What a turn needs in order to let the model point.
#[derive(Clone)]
pub struct PointTool {
    /// How the model in use writes positions.
    pub coords: PointCoords,
    pub mark: MarkFn,
}

impl std::fmt::Debug for PointTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PointTool").field("coords", &self.coords).finish_non_exhaustive()
    }
}

/// The largest x and y the model may write for `image`.
fn span(coords: PointCoords, image: &CapturedImage) -> (f64, f64) {
    match coords {
        PointCoords::Scale1000 => (1000.0, 1000.0),
        PointCoords::ImagePixels => (f64::from(image.width), f64::from(image.height)),
    }
}

/// The tool as offered to the model, in OpenAI's function format, worded for
/// this image and this model's convention.
///
/// The model is always asked for the edges of the thing, whatever is to be
/// drawn: measured 2026-12-16 on a page of 40 buttons, the three models this
/// is offered to placed every edge within 8 px on 37 to 40 of 40, and the
/// middle of their box was on the button every time. One way of answering
/// is less to get wrong than a position for some shapes and edges for others.
pub fn descriptor(coords: PointCoords, image: &CapturedImage) -> Value {
    let (sx, sy) = span(coords, image);
    let how = match coords {
        PointCoords::Scale1000 => "left, top, right and bottom run from 0 to 1000, measured from \
                                   the left edge and the top edge of the screenshot."
            .to_string(),
        PointCoords::ImagePixels => format!(
            "The screenshot is {} pixels wide and {} pixels high; left, top, right and bottom \
             are pixel positions in it, measured from the left edge and the top edge.",
            image.width, image.height
        ),
    };
    let across = json!({ "type": "integer", "minimum": 0, "maximum": sx as u32 });
    let down = json!({ "type": "integer", "minimum": 0, "maximum": sy as u32 });
    json!({
        "type": "function",
        "function": {
            "name": POINT_TOOL,
            "description": format!(
                "Mark one thing on the user's screen so they can see where it is. Call this \
                 when the user asks where something is or how to reach it, and it is visible \
                 in the screenshot. Give the box that tightly encloses it. {how} If it is not \
                 visible, do not call this; say so instead."
            ),
            "parameters": {
                "type": "object",
                "required": ["left", "top", "right", "bottom", "shape", "say"],
                "properties": {
                    "left": across,
                    "top": down,
                    "right": across,
                    "bottom": down,
                    "shape": {
                        "type": "string",
                        "enum": ["ring", "box", "underline"],
                        "description": "ring: a circle on a small thing such as a button, an \
                                        icon or a tick box. box: an outline around a wide thing \
                                        such as a text field, a menu entry, a row or a panel. \
                                        underline: a line under a word, a phrase or a line of \
                                        text, where an outline would cut through what is next \
                                        to it."
                    },
                    "label": {
                        "type": "string",
                        "description": "One to three words shown beside the mark, usually the \
                                        thing's name."
                    },
                    "say": {
                        "type": "string",
                        "description": "One short spoken sentence for the user, in their \
                                        language, saying what you marked and what to do with it."
                    }
                }
            }
        }
    })
}

/// A `point` call, read and placed on the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Pointed {
    pub at: ScreenPoint,
    /// The sentence the model wants spoken, when it gave one.
    pub say: Option<String>,
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn words(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Read the model's arguments and find the screen pixels they mean.
///
/// An `Err` is worded for the model: it is handed back as the tool's result
/// so the model can tell the user, in their language, that it could not
/// point. A position outside the image is refused rather than clamped: it
/// means the model answered in some other convention, and the nearest edge
/// is not where the thing is.
///
/// A bare `x` and `y` are accepted too and drawn as a ring; a model that
/// gives only a position has still said where.
#[allow(clippy::many_single_char_names)]
pub fn read(
    arguments: &str,
    coords: PointCoords,
    image: &CapturedImage,
) -> Result<Pointed, String> {
    let args: Value = serde_json::from_str(arguments)
        .map_err(|_| "The position could not be read; nothing was marked.".to_string())?;
    let n = |k: &str| args.get(k).and_then(number);
    let (edges, bare) = match (n("left"), n("top"), n("right"), n("bottom"), n("x"), n("y")) {
        (Some(l), Some(t), Some(r), Some(b), _, _) => {
            ((l.min(r), t.min(b), l.max(r), t.max(b)), false)
        }
        (_, _, _, _, Some(x), Some(y)) => ((x, y, x, y), true),
        _ => return Err("No left, top, right and bottom were given; nothing was marked.".into()),
    };
    let (sx, sy) = span(coords, image);
    let (l, t, r, b) = edges;
    if l < 0.0 || t < 0.0 || r > sx || b > sy {
        return Err(format!(
            "The position {l}, {t} to {r}, {b} is outside the screenshot (0 to {sx} across, 0 \
             to {sy} down); nothing was marked."
        ));
    }
    let Some(area) = image.area else {
        return Err(
            "Where this screenshot sits on the screen is unknown; nothing was marked.".to_string()
        );
    };
    let shape = match args.get("shape").and_then(Value::as_str) {
        _ if bare => PointShape::Ring,
        Some("box") => PointShape::Box,
        Some("underline") => PointShape::Underline,
        _ => PointShape::Ring,
    };
    Ok(Pointed {
        at: ScreenPoint {
            area,
            left: l / sx,
            top: t / sy,
            right: r / sx,
            bottom: b / sy,
            shape,
            label: words(args.get("label")),
        },
        say: words(args.get("say")),
    })
}

/// What the model is told once the mark is up.
pub fn marked_summary(at: &ScreenPoint) -> String {
    let what = match at.shape {
        PointShape::Ring => "A ring",
        PointShape::Box => "An outline",
        PointShape::Underline => "An underline",
    };
    at.label.as_ref().map_or_else(
        || format!("{what} is now on the user's screen at that place."),
        |l| format!("{what} labelled \"{l}\" is now on the user's screen at that place."),
    )
}

#[cfg(test)]
mod tests {
    use fono_core::screen_capture::{CaptureSource, ScreenRect};

    /// Where a point lands for a layer whose screen is 1920 by 1200.
    fn at(p: &Pointed) -> (i32, i32, u32, u32) {
        p.at.place((1920.0, 1200.0))
    }

    use super::*;

    /// A 1600 by 1000 window at 100, 50 on the screen, sent at half size.
    fn image() -> CapturedImage {
        CapturedImage {
            png_bytes: Vec::new(),
            source: CaptureSource::Region,
            width: 800,
            height: 500,
            tool: "test".into(),
            area: Some(CaptureArea::Rect(ScreenRect { x: 100, y: 50, width: 1600, height: 1000 })),
        }
    }

    #[test]
    fn edges_in_image_pixels_land_on_the_right_screen_pixels() {
        // 350..450 by 240..260 in an image half the size of what it shows.
        let p = read(
            r#"{"left": 350, "top": 240, "right": 450, "bottom": 260, "shape": "box",
                "label": "Search", "say": "Here."}"#,
            PointCoords::ImagePixels,
            &image(),
        )
        .unwrap();
        assert_eq!(at(&p), (900, 550, 200, 40));
        assert_eq!(p.at.shape, PointShape::Box);
        assert_eq!(p.at.label.as_deref(), Some("Search"));
        assert_eq!(p.say.as_deref(), Some("Here."));
    }

    #[test]
    fn the_scale_lands_on_the_same_pixels() {
        let p = read(
            r#"{"left": 437.5, "top": 480, "right": "562.5", "bottom": 520, "shape": "underline"}"#,
            PointCoords::Scale1000,
            &image(),
        )
        .unwrap();
        assert_eq!(at(&p), (900, 550, 200, 40));
        assert_eq!(p.at.shape, PointShape::Underline);
        assert_eq!(p.say, None);
    }

    #[test]
    fn edges_given_the_wrong_way_round_are_the_same_box() {
        let a = read(
            r#"{"left": 450, "top": 260, "right": 350, "bottom": 240}"#,
            PointCoords::ImagePixels,
            &image(),
        )
        .unwrap();
        assert_eq!(at(&a), (900, 550, 200, 40));
        assert_eq!(a.at.shape, PointShape::Ring, "no shape named is a ring");
    }

    #[test]
    fn a_bare_position_is_a_ring() {
        let p = read(r#"{"x": 400, "y": 250, "shape": "box"}"#, PointCoords::ImagePixels, &image())
            .unwrap();
        assert_eq!(at(&p), (900, 550, 0, 0));
        assert_eq!(p.at.shape, PointShape::Ring, "there is nothing to outline");
    }

    #[test]
    fn a_position_outside_the_image_is_refused_not_moved() {
        // 900 is a fine answer on the scale and off the edge of an 800 px image.
        let args = r#"{"left": 880, "top": 10, "right": 900, "bottom": 20}"#;
        let err = read(args, PointCoords::ImagePixels, &image()).unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(read(args, PointCoords::Scale1000, &image()).is_ok());
        let args = r#"{"left": -1, "top": 10, "right": 5, "bottom": 20}"#;
        assert!(read(args, PointCoords::Scale1000, &image()).is_err());
    }

    #[test]
    fn missing_or_broken_arguments_mark_nothing() {
        assert!(read("{}", PointCoords::Scale1000, &image()).is_err());
        assert!(read("not json", PointCoords::Scale1000, &image()).is_err());
        assert!(read(r#"{"x": 1}"#, PointCoords::Scale1000, &image()).is_err());
        assert!(
            read(r#"{"left": 1, "top": 1, "right": 5}"#, PointCoords::Scale1000, &image()).is_err()
        );
    }

    #[test]
    fn an_image_with_no_known_place_marks_nothing() {
        let mut img = image();
        img.area = None;
        let args = r#"{"left": 1, "top": 1, "right": 5, "bottom": 5}"#;
        assert!(read(args, PointCoords::Scale1000, &img).is_err());
    }

    /// A Retina picture of the whole screen is twice the size of the screen
    /// in points; the fractions do not care.
    #[test]
    fn the_whole_screen_is_scaled_to_the_drawing_layer() {
        let mut img = image();
        img.width = 3024;
        img.height = 1964;
        img.area = Some(CaptureArea::Screen);
        let p = read(
            r#"{"left": 1412, "top": 900, "right": 1612, "bottom": 1000, "shape": "box"}"#,
            PointCoords::ImagePixels,
            &img,
        )
        .unwrap();
        assert_eq!(p.at.place((1512.0, 982.0)), (756, 475, 100, 50));
    }

    #[test]
    fn the_tool_is_worded_for_the_convention() {
        let px = descriptor(PointCoords::ImagePixels, &image());
        let f = &px["function"];
        assert_eq!(f["name"], POINT_TOOL);
        assert!(f["description"].as_str().unwrap().contains("800 pixels wide and 500 pixels high"));
        assert_eq!(f["parameters"]["properties"]["right"]["maximum"], 800);
        assert_eq!(f["parameters"]["properties"]["bottom"]["maximum"], 500);
        let scale = descriptor(PointCoords::Scale1000, &image());
        let f = &scale["function"];
        assert!(f["description"].as_str().unwrap().contains("0 to 1000"));
        assert_eq!(f["parameters"]["properties"]["left"]["maximum"], 1000);
        assert_eq!(f["parameters"]["properties"]["shape"]["enum"][2], "underline");
    }
}
