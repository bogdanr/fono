// SPDX-License-Identifier: GPL-3.0-only
//! The marks the assistant draws on the screen, as the daemon sees them.
//!
//! One layer for the life of the process, started the first time a turn
//! could use it. A turn that may point gets a [`PointTool`] built here; the
//! next press of the assistant key, or Escape, takes the marks down.

use fono_assistant::PointTool;
use fono_core::config::Config;

#[cfg(feature = "interactive")]
fn layer() -> Option<&'static fono_overlay::marks::MarkLayer> {
    use std::sync::OnceLock;
    static LAYER: OnceLock<Option<fono_overlay::marks::MarkLayer>> = OnceLock::new();
    LAYER.get_or_init(fono_overlay::marks::MarkLayer::spawn).as_ref()
}

/// The assistant model this configuration resolves to on a cloud backend:
/// the one named, or the provider's vision model. Mirrors the assistant
/// factory's choice with vision on, which is the only case that points.
fn model_in_use(cfg: &Config) -> Option<(&'static str, String)> {
    let backend = cfg.assistant.backend;
    if !backend.is_cloud() {
        return None;
    }
    let provider = fono_core::providers::llm_backend_str(&backend);
    let named = cfg.assistant.cloud.model.trim();
    let model = if named.is_empty() {
        fono_core::provider_catalog::find(provider)?.assistant?.multimodal_model?.to_string()
    } else {
        named.to_string()
    };
    Some((provider, model))
}

/// What a turn needs to let the model point, or `None` when it cannot: no
/// display to draw on, or a model whose way of writing positions is unknown.
pub fn point_tool(cfg: &Config) -> Option<PointTool> {
    let (provider, model) = model_in_use(cfg)?;
    let coords = fono_core::provider_catalog::point_coords_for(provider, &model)?;
    mark_fn().map(|mark| PointTool { coords, mark })
}

/// A ring is drawn round things no larger than this, in pixels. Its inside
/// is 40 px across, so anything bigger would have the ring cut through it.
#[cfg(feature = "interactive")]
const RING_FITS: u32 = 36;

/// What to draw for a thing the model pointed at.
///
/// The model names a shape, but whether a ring suits is a matter of size,
/// which is known here: asked for the Save button, two of three models said
/// "ring" for a button 70 px wide, and the ring sat across its label. So a
/// ring is kept for small things and anything larger is outlined.
#[cfg(feature = "interactive")]
fn shape_for(
    asked: fono_assistant::PointShape,
    width: u32,
    height: u32,
) -> fono_overlay::marks::Shape {
    use fono_assistant::PointShape;
    use fono_overlay::marks::Shape;
    match asked {
        PointShape::Underline => Shape::Underline { width, height },
        PointShape::Ring if width.max(height) <= RING_FITS => Shape::Ring,
        PointShape::Ring | PointShape::Box => Shape::Box { width, height },
    }
}

#[cfg(feature = "interactive")]
fn mark_fn() -> Option<fono_assistant::MarkFn> {
    use fono_overlay::marks::Mark;
    let layer = layer()?;
    Some(std::sync::Arc::new(move |p: fono_assistant::ScreenPoint| {
        // A whole-screen picture is placed by the layer's own idea of the
        // screen's size; a rectangle the capture recorded needs none.
        let screen = match p.area {
            fono_core::screen_capture::CaptureArea::Screen => layer
                .screen_size()
                .ok_or("The size of the screen could not be read; nothing was marked.")?,
            fono_core::screen_capture::CaptureArea::Rect(_) => (0.0, 0.0),
        };
        let (x, y, width, height) = p.place(screen);
        let shape = shape_for(p.shape, width, height);
        tracing::info!(
            target: "fono.assistant",
            x, y, width, height, asked = ?p.shape, drawn = ?shape, label = ?p.label,
            "marking the screen"
        );
        let mark = Mark::at(x, y).shaped(shape).labelled(p.label.unwrap_or_default());
        layer.show(vec![mark]);
        Ok(())
    }))
}

#[cfg(not(feature = "interactive"))]
fn mark_fn() -> Option<fono_assistant::MarkFn> {
    None
}

/// Take down whatever is marked. Safe to call when nothing is.
pub fn clear() {
    #[cfg(feature = "interactive")]
    if let Some(layer) = layer() {
        layer.clear();
    }
}

#[cfg(test)]
mod tests {
    use fono_core::config::LlmBackend;

    use super::*;

    #[cfg(feature = "interactive")]
    #[test]
    fn a_ring_is_kept_for_small_things_only() {
        use fono_assistant::PointShape;
        use fono_overlay::marks::Shape;
        assert_eq!(shape_for(PointShape::Ring, 24, 24), Shape::Ring);
        assert_eq!(shape_for(PointShape::Ring, 0, 0), Shape::Ring, "a bare position");
        assert_eq!(
            shape_for(PointShape::Ring, 70, 34),
            Shape::Box { width: 70, height: 34 },
            "a ring would sit across the button's label"
        );
        assert_eq!(shape_for(PointShape::Box, 24, 24), Shape::Box { width: 24, height: 24 });
        assert_eq!(
            shape_for(PointShape::Underline, 160, 18),
            Shape::Underline { width: 160, height: 18 }
        );
    }

    #[test]
    fn the_model_in_use_is_the_named_one_or_the_vision_default() {
        let mut cfg = Config::default();
        cfg.assistant.backend = LlmBackend::OpenRouter;
        assert_eq!(model_in_use(&cfg), Some(("openrouter", "qwen/qwen4-35b-a3b".to_string())));
        cfg.assistant.cloud.model = "anthropic/claude-haiku-5.5".into();
        assert_eq!(
            model_in_use(&cfg),
            Some(("openrouter", "anthropic/claude-haiku-5.5".to_string()))
        );
        // No vision model in the catalogue, and nothing named.
        cfg.assistant.backend = LlmBackend::Cerebras;
        cfg.assistant.cloud.model.clear();
        assert_eq!(model_in_use(&cfg), None);
        cfg.assistant.backend = LlmBackend::Local;
        assert_eq!(model_in_use(&cfg), None);
    }
}
