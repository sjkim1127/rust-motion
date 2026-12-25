//! Backend-independent draw data of one 3D viewport.
//!
//! [`prepare`](super::prepare::prepare) turns a [`Scene3D`](super::Scene3D) into a
//! [`Scene3DFrame`]. The CPU reference rasterizer and the GPU backends draw the same
//! frame, so geometry, instancing, sorting and light setup cannot differ between them.
//! The `#[repr(C)]` structs are uploaded to GPU buffers as they are; shaders declare the
//! same layouts.
//!
//! # Drawing order
//!
//! 1. For every entry `i` of [`Scene3DFrame::shadow_views`], a depth map of
//!    `size × size` texels (`size` = `bias[2]`) cleared to `0.0`: every opaque batch with
//!    `casts_shadow`, no culling, one sample per texel centre, keeping the largest depth.
//! 2. A `width × height` colour target with 4× MSAA, cleared to `clear`, and a depth
//!    buffer cleared to `0.0` (reverse Z: larger is nearer). In order: opaque batches
//!    (depth test `>`, depth write), opaque lines (`>=`, write), transparent batches
//!    (`>`, no write, premultiplied source-over), transparent lines (`>=`, no write,
//!    blended). Surfaces shade once per pixel at the pixel centre.
//! 3. The four samples average into premultiplied sRGB-encoded RGBA8.

use serde::{Deserialize, Serialize};
use tiny_skia::Transform;

/// Largest full viewport side, in pixels, that is drawn.
pub(crate) const MAX_VIEWPORT_SIDE: f32 = 1_048_576.0;

/// Material kind: metallic-roughness.
pub(crate) const MATERIAL_PBR: u32 = 0;
/// Material kind: constant colour, already sRGB encoded.
pub(crate) const MATERIAL_UNLIT: u32 = 1;
/// Material kind: Blinn-Phong.
pub(crate) const MATERIAL_BLINN: u32 = 2;

pub(crate) const LIGHT_AMBIENT: u32 = 0;
pub(crate) const LIGHT_DIRECTIONAL: u32 = 1;
pub(crate) const LIGHT_POINT: u32 = 2;
pub(crate) const LIGHT_SPOT: u32 = 3;

/// A 3D viewport: its full size sets the projection, and only `crop` is rasterized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Viewport3D {
    pub width: u32,
    pub height: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_width: u32,
    pub crop_height: u32,
}

impl Viewport3D {
    pub(crate) fn full(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            crop_x: 0,
            crop_y: 0,
            crop_width: width,
            crop_height: height,
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.crop_width > 0
            && self.crop_height > 0
            && self
                .crop_x
                .checked_add(self.crop_width)
                .is_some_and(|right| right <= self.width)
            && self
                .crop_y
                .checked_add(self.crop_height)
                .is_some_and(|bottom| bottom <= self.height)
    }
}

/// The opacity a viewport of `node_opacity` is drawn with under the `inherited` opacity of
/// its groups, or `None` if it draws nothing. The CPU renderer and every GPU path decide with
/// this. A NaN counts as opaque, since `f32::min` drops it.
pub(crate) fn viewport_opacity(inherited: f32, node_opacity: f32) -> Option<f32> {
    let opacity = (inherited * node_opacity).min(1.0);
    (opacity > 0.0).then_some(opacity)
}

/// Where a viewport lands on a canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement3D {
    /// Canvas position of the cropped target's top-left pixel.
    pub origin: [u32; 2],
    pub viewport: Viewport3D,
}

/// Place the viewport `[x, y, w, h]`, drawn under `transform`, on a canvas.
///
/// Edges snap to whole pixels. Returns `None` when `transform` is not a translation with
/// a positive scale, so the viewport has to be rendered off screen and resampled, and
/// `Some(None)` when nothing of it lands on the canvas.
pub(crate) fn place_viewport(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    transform: Transform,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<Option<Placement3D>> {
    if transform.kx != 0.0 || transform.ky != 0.0 || transform.sx <= 0.0 || transform.sy <= 0.0 {
        return None;
    }
    let left = (transform.sx * x + transform.tx).round();
    let top = (transform.sy * y + transform.ty).round();
    let right = (transform.sx * (x + w) + transform.tx).round();
    let bottom = (transform.sy * (y + h) + transform.ty).round();
    let (width, height) = (right - left, bottom - top);
    // Written so that NaN anywhere draws nothing.
    let drawable = |side: f32| (1.0..=MAX_VIEWPORT_SIDE).contains(&side);
    if !drawable(width) || !drawable(height) || !left.is_finite() || !top.is_finite() {
        return Some(None);
    }
    let visible_left = left.max(0.0);
    let visible_top = top.max(0.0);
    let visible_right = right.min(canvas_width as f32);
    let visible_bottom = bottom.min(canvas_height as f32);
    if visible_right <= visible_left || visible_bottom <= visible_top {
        return Some(None);
    }
    Some(Some(Placement3D {
        origin: [visible_left as u32, visible_top as u32],
        viewport: Viewport3D {
            width: width as u32,
            height: height as u32,
            crop_x: (visible_left - left) as u32,
            crop_y: (visible_top - top) as u32,
            crop_width: (visible_right - visible_left) as u32,
            crop_height: (visible_bottom - visible_top) as u32,
        },
    }))
}

macro_rules! gpu_struct {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Debug, Clone, Copy, Default, PartialEq)]
        #[cfg_attr(any(feature = "gpu", feature = "metal"), derive(bytemuck::Pod, bytemuck::Zeroable))]
        pub(crate) struct $name {
            $($(#[$field_meta])* pub $field: $ty),*
        }
    };
}

gpu_struct!(
    /// A mesh vertex in model space (vertex buffer, stride 24).
    Vertex3D {
        position: [f32; 3],
        normal: [f32; 3],
    }
);

gpu_struct!(
    /// One drawn instance (storage buffer, stride 128).
    InstanceData {
        /// Column-major model matrix.
        model: [[f32; 4]; 4],
        /// Columns of the normal matrix; `w` is unused.
        normal: [[f32; 4]; 3],
        /// `x` is the material index.
        material: [u32; 4],
    }
);

gpu_struct!(
    /// Surface parameters (storage buffer, stride 80).
    MaterialData {
        /// Linear base colour and opacity; sRGB encoded for [`MATERIAL_UNLIT`].
        base: [f32; 4],
        /// Linear emissive radiance; `w` is unused.
        emissive: [f32; 4],
        /// `x` metallic, `y` roughness, `z` Blinn ambient, `w` Blinn diffuse.
        params: [f32; 4],
        /// `x` Blinn specular, `y` Blinn shininess.
        blinn: [f32; 4],
        /// `x` is the material kind.
        kind: [u32; 4],
    }
);

gpu_struct!(
    /// One light (storage buffer, stride 80).
    LightData {
        /// `xyz` position, `w` range.
        position_range: [f32; 4],
        /// `xyz` unit direction the light travels, `w` falloff exponent.
        direction_decay: [f32; 4],
        /// Linear colour times intensity; `w` is unused.
        color: [f32; 4],
        /// `x` cosine of the inner cone angle, `y` of the outer one.
        cone: [f32; 4],
        /// `x` light kind, `y` first shadow view, `z` number of shadow views.
        kind: [u32; 4],
    }
);

gpu_struct!(
    /// One shadow map view (storage buffer, stride 112). View `i` is array layer `i`.
    ShadowViewData {
        view_proj: [[f32; 4]; 4],
        /// `xyz` light position, `w` world size of one texel (at unit distance for a
        /// perspective view).
        position_texel: [f32; 4],
        /// `xyz` unit view axis, `w` is `1` for a perspective view.
        axis_kind: [f32; 4],
        /// `x` absolute depth bias, `y` relative depth bias, `z` map side in texels.
        bias: [f32; 4],
    }
);

gpu_struct!(
    /// Per-frame constants (uniform or storage buffer, 112 bytes).
    ViewData {
        view_proj: [[f32; 4]; 4],
        /// `xyz` camera position.
        camera: [f32; 4],
        /// `xyz` unit camera forward, `w` is `1` for an orthographic camera.
        forward_ortho: [f32; 4],
        /// `x` light count, `y` is `1` when the scene has no lights.
        counts: [u32; 4],
    }
);

gpu_struct!(
    /// A wireframe vertex, already projected (vertex buffer, stride 32).
    LineVertex {
        clip: [f32; 4],
        /// Premultiplied sRGB-encoded colour.
        color: [f32; 4],
    }
);

/// Which faces a batch drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Cull3D {
    None,
    Back,
    Front,
}

/// Instances of one mesh drawn with one pipeline state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Batch3D {
    pub first_index: u32,
    pub index_count: u32,
    /// The vertices the indices refer to, for the CPU transform stage.
    pub first_vertex: u32,
    pub vertex_count: u32,
    pub first_instance: u32,
    pub instance_count: u32,
    pub cull: Cull3D,
    /// The model matrices mirror, so front faces are clockwise.
    pub mirrored: bool,
    pub casts_shadow: bool,
}

/// Everything needed to draw one 3D viewport.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scene3DFrame {
    /// Size of the colour target (the viewport's crop).
    pub width: u32,
    pub height: u32,
    /// Premultiplied sRGB clear colour.
    pub clear: [u8; 4],
    pub view: ViewData,
    pub vertices: Vec<Vertex3D>,
    pub indices: Vec<u32>,
    pub instances: Vec<InstanceData>,
    pub materials: Vec<MaterialData>,
    pub lights: Vec<LightData>,
    pub shadow_views: Vec<ShadowViewData>,
    /// Side of the shadow map array layers, `0` without shadows.
    pub shadow_size: u32,
    pub opaque: Vec<Batch3D>,
    /// Drawn in this order, back to front.
    pub transparent: Vec<Batch3D>,
    /// Triangle lists.
    pub opaque_lines: Vec<LineVertex>,
    pub transparent_lines: Vec<LineVertex>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_crops_a_viewport() {
        let placement = place_viewport(-10.0, 5.0, 100.0, 50.0, Transform::identity(), 64, 48)
            .expect("axis aligned")
            .expect("visible");
        assert_eq!(placement.origin, [0, 5]);
        assert_eq!(
            placement.viewport,
            Viewport3D {
                width: 100,
                height: 50,
                crop_x: 10,
                crop_y: 0,
                crop_width: 64,
                crop_height: 43,
            }
        );
        assert!(placement.viewport.is_valid());
    }

    #[test]
    fn rejects_rotation_and_off_canvas_viewports() {
        let rotated = Transform::from_rotate(10.0);
        assert!(place_viewport(0.0, 0.0, 8.0, 8.0, rotated, 64, 64).is_none());
        let flipped = Transform::from_scale(-1.0, 1.0);
        assert!(place_viewport(0.0, 0.0, 8.0, 8.0, flipped, 64, 64).is_none());
        for (x, w) in [(100.0, 8.0), (0.0, 0.0), (0.0, f32::NAN), (f32::NAN, 8.0)] {
            assert_eq!(
                place_viewport(x, 0.0, w, 8.0, Transform::identity(), 64, 64),
                Some(None),
                "x={x} w={w}"
            );
        }
    }
}
