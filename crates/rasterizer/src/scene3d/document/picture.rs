//! A resolved scene as a still picture, drawn by the CPU renderer.

use super::ResolvedScene;
use crate::scene3d::render_scene3d_software;
use tiny_skia::{Pixmap, Transform};

/// A drawn scene: a PNG and its size in pixels.
#[derive(Debug, Clone)]
pub struct Picture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The encoded PNG.
    pub png: Vec<u8>,
}

/// Draw `resolved` at its viewport size. `max_side` shrinks the picture, keeping its shape, so
/// that its longer side is at most that many pixels.
///
/// # Errors
///
/// Returns a message when the picture cannot be allocated or encoded.
pub fn render_png(resolved: &ResolvedScene, max_side: Option<u32>) -> Result<Picture, String> {
    let (width, height) = fit(resolved.viewport.width, resolved.viewport.height, max_side);
    let mut pixmap = Pixmap::new(width, height)
        .ok_or_else(|| format!("cannot allocate a {width}x{height} picture"))?;
    render_scene3d_software(
        &resolved.scene,
        0.0,
        0.0,
        width as f32,
        height as f32,
        1.0,
        &mut pixmap,
        Transform::identity(),
    );
    let png = pixmap
        .encode_png()
        .map_err(|error| format!("cannot encode the PNG: {error}"))?;
    Ok(Picture { width, height, png })
}

fn fit(width: u32, height: u32, max_side: Option<u32>) -> (u32, u32) {
    let longer = width.max(height);
    let Some(max_side) = max_side.filter(|&max| max < longer) else {
        return (width, height);
    };
    let scale = f64::from(max_side) / f64::from(longer);
    let side = |pixels: u32| ((f64::from(pixels) * scale).round() as u32).max(1);
    (side(width), side(height))
}
