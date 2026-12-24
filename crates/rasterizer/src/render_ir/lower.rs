//! Scene-to-RenderGraph lowering.
//!
//! Translates the public 1.x [`Scene`] representation into an explicit,
//! backend-independent [`RenderGraph`] and [`ExecutionPlan`] without introducing
//! any graphics-API types.

use super::color_ops::{bake_channel_table, color_class, encode_point_ops, ColorClass};
use super::photo_ops::{encode_photo_filter, matte_values};
use super::types::*;
use super::validate::{ExecutionPlan, GraphValidationError};
use crate::backend::FrameConfig;
use crate::scene::{BlendMode, ClipRegion, Color, Scene, SceneFilter, SceneNode};
use tiny_skia::Transform;

/// Target capability and resource constraints used while lowering a [`Scene`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LowerOptions {
    pub(crate) max_texture_dimension_2d: u32,
    pub(crate) capabilities: CapabilityFlags,
    pub(crate) msaa_samples: u32,
}

impl Default for LowerOptions {
    fn default() -> Self {
        Self {
            max_texture_dimension_2d: u32::MAX,
            capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
                .union(CapabilityFlags::RASTER_2D_MESH)
                .union(CapabilityFlags::RASTER_2D_IMAGE)
                .union(CapabilityFlags::RASTER_2D_TEXT)
                .union(CapabilityFlags::BLEND_BASIC)
                .union(CapabilityFlags::BLEND_EXTENDED)
                .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
                .union(CapabilityFlags::PATH_MASK)
                .union(CapabilityFlags::SHADER_PASS)
                .union(CapabilityFlags::COPY_OP)
                .union(CapabilityFlags::CPU_ISLAND)
                .union(CapabilityFlags::RASTER_EXTENDED),
            msaa_samples: 1,
        }
    }
}

/// Canonical GPU shader blend code for a [`BlendMode`], shared by lowering,
/// inline compilation, and offscreen `PassOp::Composite`.
///
/// Returns `Some(0)` for `Normal`, `Some(1..=25)` for all W3C/PSD modes
/// implemented in the GPU shaders, and `None` for modes requiring CPU fallback.
pub(crate) fn gpu_blend_mode_code(mode: BlendMode) -> Option<u32> {
    match mode {
        BlendMode::Normal => Some(0),
        BlendMode::Multiply => Some(1),
        BlendMode::Screen => Some(2),
        BlendMode::Darken => Some(3),
        BlendMode::Lighten => Some(4),
        BlendMode::Overlay => Some(5),
        BlendMode::HardLight => Some(6),
        BlendMode::ColorDodge => Some(7),
        BlendMode::ColorBurn => Some(8),
        BlendMode::SoftLight => Some(9),
        BlendMode::Difference => Some(10),
        BlendMode::Exclusion => Some(11),
        BlendMode::LinearBurn => Some(12),
        BlendMode::LinearDodge => Some(13),
        BlendMode::VividLight => Some(14),
        BlendMode::LinearLight => Some(15),
        BlendMode::PinLight => Some(16),
        BlendMode::HardMix => Some(17),
        BlendMode::Subtract => Some(18),
        BlendMode::Divide => Some(19),
        BlendMode::DarkerColor => Some(20),
        BlendMode::LighterColor => Some(21),
        BlendMode::Hue => Some(22),
        BlendMode::Saturation => Some(23),
        BlendMode::Color => Some(24),
        BlendMode::Luminosity => Some(25),
        _ => None,
    }
}

/// Whether inline opacity rewriting is supported for an expression-style WGSL shader snippet.
pub(crate) fn shader_inline_opacity_supported(source: &str) -> bool {
    !source.contains("@fragment") && source.contains("return ")
}

/// Texture children can carry the layer opacity directly on their GPU
/// instances when their axis-aligned bounds do not overlap. In that case the
/// group opacity cannot change a pixel more than once, so this is equivalent
/// to compositing the group into an offscreen surface first. Overlapping or
/// transformed children still require an offscreen layer.
pub(crate) fn gpu_normal_texture_layer_supported(nodes: &[SceneNode], parent: Transform) -> bool {
    let mut bounds = Vec::with_capacity(nodes.len());
    fn collect(nodes: &[SceneNode], transform: Transform, bounds: &mut Vec<[f32; 4]>) -> bool {
        for node in nodes {
            match node {
                SceneNode::Image { x, y, w, h, .. }
                | SceneNode::Video { x, y, w, h, .. }
                | SceneNode::Lottie { x, y, w, h, .. } => {
                    if ![*x, *y, *w, *h].iter().all(|value| value.is_finite())
                        || *w <= 0.0
                        || *h <= 0.0
                    {
                        return false;
                    }
                    let mut corners = [
                        tiny_skia::Point::from_xy(*x, *y),
                        tiny_skia::Point::from_xy(*x + *w, *y),
                        tiny_skia::Point::from_xy(*x, *y + *h),
                        tiny_skia::Point::from_xy(*x + *w, *y + *h),
                    ];
                    for corner in &mut corners {
                        transform.map_point(corner);
                    }
                    let min_x = corners
                        .iter()
                        .map(|point| point.x)
                        .fold(f32::INFINITY, f32::min);
                    let min_y = corners
                        .iter()
                        .map(|point| point.y)
                        .fold(f32::INFINITY, f32::min);
                    let max_x = corners
                        .iter()
                        .map(|point| point.x)
                        .fold(f32::NEG_INFINITY, f32::max);
                    let max_y = corners
                        .iter()
                        .map(|point| point.y)
                        .fold(f32::NEG_INFINITY, f32::max);
                    if ![min_x, min_y, max_x, max_y]
                        .iter()
                        .all(|value| value.is_finite())
                    {
                        return false;
                    }
                    bounds.push([min_x, min_y, max_x - min_x, max_y - min_y]);
                }
                SceneNode::Group {
                    transform: group_transform,
                    children,
                    ..
                } => {
                    if !collect(
                        children,
                        transform.pre_concat(group_transform.to_tiny_skia()),
                        bounds,
                    ) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }
    if !collect(nodes, parent, &mut bounds) {
        return false;
    }
    if bounds.is_empty() {
        return false;
    }
    for (index, first) in bounds.iter().enumerate() {
        for second in &bounds[index + 1..] {
            let separated = first[0] + first[2] <= second[0]
                || second[0] + second[2] <= first[0]
                || first[1] + first[3] <= second[1]
                || second[1] + second[3] <= first[1];
            if !separated {
                return false;
            }
        }
    }
    true
}

/// Return the narrow overlap case that can be rendered with one offscreen
/// texture and one explicit composite pass.
pub(crate) fn trailing_overlap_texture_layer(scene: &Scene) -> Option<(Scene, Scene, f32)> {
    let SceneNode::Layer {
        opacity,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        filters,
        shadow: None,
        children,
        ..
    } = scene.nodes.last()?
    else {
        return None;
    };
    if *opacity >= 1.0
        || !opacity.is_finite()
        || !filters.iter().all(|filter| {
            matches!(
                filter,
                crate::scene::SceneFilter::Opacity { amount }
                    if amount.is_finite() && (0.0..=1.0).contains(amount)
            )
        })
        || children.len() < 2
        || gpu_normal_texture_layer_supported(children, Transform::identity())
    {
        return None;
    }
    if !children.iter().any(|node| {
        matches!(
            node,
            SceneNode::Image { .. }
                | SceneNode::Video { .. }
                | SceneNode::Lottie { .. }
                | SceneNode::Group { .. }
        )
    }) {
        return None;
    }
    Some((
        Scene {
            nodes: scene.nodes[..scene.nodes.len() - 1].to_vec(),
        },
        Scene {
            nodes: children.clone(),
        },
        filters
            .iter()
            .fold(*opacity, |opacity, filter| match filter {
                crate::scene::SceneFilter::Opacity { amount } => opacity * amount,
                _ => opacity,
            }),
    ))
}

/// Whether the per-instance effects of the single-pass rasterizer give the same
/// pixels as filtering the composited layer. The instance effects apply one fixed
/// order to each primitive, so only a single colour filter qualifies, and only if it
/// is linear in premultiplied colour or the layer holds a single flat primitive.
pub(crate) fn inline_effects_exact(filters: &[SceneFilter], children: &[SceneNode]) -> bool {
    let mut colour = filters.iter().filter(|f| {
        !matches!(
            f,
            SceneFilter::Opacity { .. } | SceneFilter::TemporalDenoise { .. }
        )
    });
    let Some(filter) = colour.next() else {
        return true;
    };
    if colour.next().is_some() {
        return false;
    }
    let linear = match filter {
        SceneFilter::Grayscale { .. }
        | SceneFilter::Tint { .. }
        | SceneFilter::Duotone { .. }
        | SceneFilter::Invert { .. } => true,
        SceneFilter::Vignette {
            offset,
            darkness,
            roundness,
        } => {
            (0.0..=2.0).contains(offset)
                && (0.0..=1.0).contains(darkness)
                && (0.0..=1.0).contains(roundness)
        }
        SceneFilter::Brightness { amount } => *amount <= 1.0,
        SceneFilter::Contrast { factor } | SceneFilter::Saturation { factor } => *factor <= 1.0,
        _ => false,
    };
    linear
        || matches!(
            children,
            [SceneNode::Rect { stroke: None, .. }
                | SceneNode::Circle { stroke: None, .. }
                | SceneNode::LinearGradient { .. }
                | SceneNode::RadialGradient { .. }]
        )
}

/// Inspect a slice of [`SceneNode`]s and summarize the capabilities required to rasterize them.
pub(crate) fn required_capabilities_for_nodes(nodes: &[SceneNode]) -> CapabilityFlags {
    let mut caps = CapabilityFlags::NONE;
    for node in nodes {
        match node {
            SceneNode::Rect { .. }
            | SceneNode::Circle { .. }
            | SceneNode::LinearGradient { .. }
            | SceneNode::RadialGradient { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_ANALYTIC);
            }
            SceneNode::Path { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_MESH);
            }
            SceneNode::Image { .. }
            | SceneNode::Video { .. }
            | SceneNode::Lottie { .. }
            | SceneNode::Gif { .. }
            | SceneNode::Emoji { .. }
            | SceneNode::AudioVisualizer { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_IMAGE);
            }
            SceneNode::Text { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_TEXT);
            }
            SceneNode::Shader { .. } => {
                caps = caps.union(CapabilityFlags::SHADER_PASS);
            }
            SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
                caps = caps.union(required_capabilities_for_nodes(children));
            }
            SceneNode::Layer {
                blend_mode,
                clip,
                mask,
                filters,
                children,
                ..
            } => {
                match gpu_blend_mode_code(*blend_mode) {
                    Some(0) => {}
                    Some(_) => {
                        caps = caps.union(CapabilityFlags::BLEND_BASIC);
                    }
                    None => {
                        caps = caps.union(CapabilityFlags::BLEND_EXTENDED);
                    }
                }
                if !crate::render_ir::validate::layer_has_only_gpu_basic_effects(node)
                    || !inline_effects_exact(filters, children)
                {
                    caps = caps.union(CapabilityFlags::RASTER_EXTENDED);
                }
                if matches!(clip, Some(ClipRegion::Path { .. }))
                    || mask
                        .as_deref()
                        .is_some_and(|m| m.iter().any(|n| matches!(n, SceneNode::Path { .. })))
                {
                    caps = caps.union(CapabilityFlags::PATH_MASK);
                }
                caps = caps.union(required_capabilities_for_nodes(children));
            }
            SceneNode::TrackMatte { target, matte, .. } => {
                caps = caps.union(CapabilityFlags::BLEND_EXTENDED);
                caps = caps.union(required_capabilities_for_nodes(std::slice::from_ref(
                    target.as_ref(),
                )));
                caps = caps.union(required_capabilities_for_nodes(std::slice::from_ref(
                    matte.as_ref(),
                )));
            }
            SceneNode::Audio { .. } => {}
            SceneNode::AnimatedStroke { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_IMAGE);
            }
            SceneNode::VectorShape { path, .. } if doc_path_is_gpu_compatible(path) => {
                caps = caps.union(CapabilityFlags::RASTER_2D_MESH);
            }
            SceneNode::VectorShape { path, .. } if doc_path_is_gpu_patch_compatible(path) => {
                caps = caps.union(CapabilityFlags::RASTER_2D_IMAGE);
            }
            SceneNode::Scene3D { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_2D_MESH);
            }
            SceneNode::FractalNoise { .. } | SceneNode::VectorShape { .. } => {
                caps = caps.union(CapabilityFlags::RASTER_EXTENDED);
            }
        }
    }
    caps
}

enum GpuLayerFilter {
    /// Consecutive colour filters that share a kernel. `params` is filled once
    /// the layer is known to need an offscreen surface.
    Color {
        class: ColorClass,
        filters: Vec<SceneFilter>,
        params: Vec<f32>,
    },
    /// An `Opacity` filter followed by other filters.
    Opacity(f32),
    BoxBlur {
        radius: u32,
        edge_repeat: bool,
    },
    Lut3D(Vec<f32>),
    ChromaticAberration {
        dx: f32,
        dy: f32,
    },
    Distort {
        mode: f32,
        param0: f32,
        param1: f32,
    },
    SurfaceBlur {
        radius: u32,
        threshold: f32,
    },
    Sharpen {
        sigma: f32,
        mode: f32,
        param0: f32,
        param1: f32,
    },
    RadialBlur {
        amount: f32,
        spin: bool,
        center_x: f32,
        center_y: f32,
    },
    MotionBlur {
        dx_total: f32,
        dy_total: f32,
        samples: u32,
        kernel_kind: u32,
    },
    LensCorrection {
        distortion: [f32; 4],
        vignette: [f32; 3],
        tca: [f32; 2],
        center: [f32; 2],
    },
    /// Noise the size of the canvas, blended over the layer.
    FractalNoise {
        config: crate::vfx::FractalNoise,
        opacity: f32,
        blend_mode: BlendMode,
    },
    DisplacementMap {
        map_w: u32,
        map_h: u32,
        channel_x: u32,
        channel_y: u32,
        wrap: u32,
        max_h: f32,
        max_v: f32,
        has_map: bool,
        packed_pairs: Vec<f32>,
    },
    OpticalGlow {
        threshold: f32,
        radius: f32,
        intensity: f32,
        anamorphic_ratio: f32,
        tint: [f32; 4],
        blend_screen: bool,
    },
    FilmEmulation {
        grain_amount: f32,
        grain_size: f32,
        grain_roughness: f32,
        grain_seed: u32,
        halation_intensity: f32,
        halation_threshold: f32,
        halation_radius: f32,
        halation_color: [f32; 4],
    },
}

/// Fold `Opacity` filters into a single multiplier and lower any sequence of
/// GPU compute filters (`Blur`, `BoxBlur`, `Lut3D`) in authored order.
/// Returns `None` if any filter is unsupported or has invalid parameters.
fn parse_gpu_layer_filters(
    filters: &[SceneFilter],
    opts: &LowerOptions,
) -> Option<(f32, Vec<GpuLayerFilter>)> {
    let mut compute_filters = Vec::new();
    for filter in filters {
        if opts.capabilities.contains(CapabilityFlags::COLOR_KERNELS) {
            if let Some(class) = color_class(filter) {
                match compute_filters.last_mut() {
                    Some(GpuLayerFilter::Color {
                        class: last,
                        filters,
                        ..
                    }) if *last == class && class != ColorClass::Photo => {
                        filters.push(filter.clone());
                    }
                    _ => compute_filters.push(GpuLayerFilter::Color {
                        class,
                        filters: vec![filter.clone()],
                        params: Vec::new(),
                    }),
                }
                continue;
            }
        }
        match filter {
            // The CPU keeps no earlier frame here, so it leaves the layer as it is.
            SceneFilter::TemporalDenoise { .. } => {}
            SceneFilter::Opacity { amount }
                if amount.is_finite() && (0.0..=1.0).contains(amount) =>
            {
                compute_filters.push(GpuLayerFilter::Opacity(*amount));
            }
            SceneFilter::Blur { sigma } if sigma.is_finite() && (0.0..=100.0).contains(sigma) => {
                if !opts.capabilities.contains(CapabilityFlags::COMPUTE_PASS) {
                    return None;
                }
                let radius = (sigma * 1.5).ceil().clamp(0.0, 128.0) as u32;
                if radius > 0 {
                    compute_filters.push(GpuLayerFilter::BoxBlur {
                        radius,
                        edge_repeat: false,
                    });
                }
            }
            SceneFilter::BoxBlur { radius }
                if radius.is_finite() && (0.0..=128.0).contains(radius) =>
            {
                if !opts.capabilities.contains(CapabilityFlags::COMPUTE_PASS) {
                    return None;
                }
                let r = radius.round() as u32;
                if r > 4
                    && !opts
                        .capabilities
                        .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                if r > 0 {
                    // Matches `algo::blur::boxed`: small radii (r <= 4) use `conv_sep`
                    // with transparent zero-padding; larger radii use `box_blur` with
                    // repeated edge pixels.
                    compute_filters.push(GpuLayerFilter::BoxBlur {
                        radius: r,
                        edge_repeat: r > 4,
                    });
                }
            }
            SceneFilter::Lut3D {
                cube_content,
                amount,
                tetrahedral,
            } if amount.is_finite() => {
                if !opts.capabilities.contains(CapabilityFlags::COMPUTE_PASS) {
                    return None;
                }
                let lut = resolve_lut3d_for_gpu(cube_content)?;
                compute_filters.push(GpuLayerFilter::Lut3D(encode_lut3d_params(
                    &lut,
                    *amount,
                    *tetrahedral,
                )));
            }
            SceneFilter::ChromaticAberration {
                offset_x,
                offset_y,
                angle_rad,
            } if offset_x.is_finite() && offset_y.is_finite() && angle_rad.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let cos_a = angle_rad.cos();
                let sin_a = angle_rad.sin();
                let dx = offset_x * cos_a - offset_y * sin_a;
                let dy = offset_x * sin_a + offset_y * cos_a;
                if dx.abs() >= 1e-6 || dy.abs() >= 1e-6 {
                    compute_filters.push(GpuLayerFilter::ChromaticAberration { dx, dy });
                }
            }
            SceneFilter::Twirl { angle } if angle.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Distort {
                    mode: DISTORT_MODE_TWIRL,
                    param0: angle.to_radians(),
                    param1: 0.0,
                });
            }
            SceneFilter::Pinch { amount } if amount.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Distort {
                    mode: DISTORT_MODE_PINCH,
                    param0: (amount / 100.0).clamp(-1.0, 1.0),
                    param1: 0.0,
                });
            }
            SceneFilter::Spherize { amount } if amount.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Distort {
                    mode: DISTORT_MODE_SPHERIZE,
                    param0: (amount / 100.0).clamp(-1.0, 1.0),
                    param1: 0.0,
                });
            }
            SceneFilter::Ripple { amount, size } if amount.is_finite() && size.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let len = if *size < 5.0 {
                    8.0
                } else if *size > 20.0 {
                    32.0
                } else {
                    16.0
                };
                let amp = amount / 100.0 * len / 8.0;
                compute_filters.push(GpuLayerFilter::Distort {
                    mode: DISTORT_MODE_RIPPLE,
                    param0: amp,
                    param1: len,
                });
            }
            SceneFilter::SurfaceBlur { radius, threshold }
                if radius.is_finite()
                    && (0.0..=16.0).contains(radius)
                    && threshold.is_finite()
                    && *threshold >= 0.0 =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let r = radius.round() as u32;
                if r > 0 {
                    compute_filters.push(GpuLayerFilter::SurfaceBlur {
                        radius: r,
                        threshold: (threshold.max(1.0) / 255.0) * 2.5,
                    });
                }
            }
            SceneFilter::UnsharpMask {
                amount,
                radius,
                threshold,
            } if amount.is_finite()
                && radius.is_finite()
                && (0.0..=24.0).contains(radius)
                && threshold.is_finite() =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Sharpen {
                    sigma: *radius,
                    mode: SHARPEN_MODE_UNSHARP,
                    param0: amount / 100.0,
                    param1: threshold / 255.0,
                });
            }
            SceneFilter::HighPass { radius }
                if radius.is_finite() && *radius > 0.0 && *radius <= 24.0 =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Sharpen {
                    sigma: *radius,
                    mode: SHARPEN_MODE_HIGH_PASS,
                    param0: 0.0,
                    param1: 0.0,
                });
            }
            SceneFilter::SmartSharpen {
                amount,
                radius,
                reduce_noise,
            } if amount.is_finite()
                && radius.is_finite()
                && (0.0..=24.0).contains(radius)
                && reduce_noise.is_finite() =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::Sharpen {
                    sigma: *radius,
                    mode: SHARPEN_MODE_SMART,
                    param0: amount / 100.0,
                    param1: (reduce_noise / 100.0).clamp(0.0, 1.0),
                });
            }
            SceneFilter::RadialBlur {
                amount,
                spin,
                center_x,
                center_y,
            } if amount.is_finite()
                && *amount >= 0.0
                && center_x.is_finite()
                && center_y.is_finite() =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::RadialBlur {
                    amount: amount.clamp(1.0, 100.0),
                    spin: *spin,
                    center_x: *center_x,
                    center_y: *center_y,
                });
            }
            SceneFilter::DirectionalMotionBlur {
                angle_deg,
                length,
                samples,
                kernel,
            } if angle_deg.is_finite() && length.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let len = length.max(0.0);
                if len >= 0.25 && *samples > 1 {
                    let rad = angle_deg.to_radians();
                    let kernel_kind = match kernel {
                        crate::motion_blur::TemporalFilterKernel::Box => 0,
                        crate::motion_blur::TemporalFilterKernel::Triangle => 1,
                        crate::motion_blur::TemporalFilterKernel::Gaussian => 2,
                    };
                    compute_filters.push(GpuLayerFilter::MotionBlur {
                        dx_total: rad.cos() * len,
                        dy_total: rad.sin() * len,
                        samples: (*samples).clamp(3, 64),
                        kernel_kind,
                    });
                }
            }
            SceneFilter::CameraMotionBlur {
                shutter_angle,
                samples,
                shutter_phase,
                angle_deg,
                kernel,
            } if shutter_angle.is_finite() && shutter_phase.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let angle_clamped = shutter_angle.clamp(0.0, 360.0);
                if angle_clamped >= 0.01 && *samples > 1 {
                    let angle = angle_deg.unwrap_or(0.0);
                    if !angle.is_finite() {
                        return None;
                    }
                    // `length` depends on canvas width (`(w * 0.2 * exposure).max(4.0)`),
                    // encoded as a sentinel negative length for emission-time expansion.
                    let exposure = angle_clamped / 360.0;
                    let rad = angle.to_radians();
                    let kernel_kind = match kernel {
                        crate::motion_blur::TemporalFilterKernel::Box => 0,
                        crate::motion_blur::TemporalFilterKernel::Triangle => 1,
                        crate::motion_blur::TemporalFilterKernel::Gaussian => 2,
                    };
                    // Store cos/sin scaled by -exposure so emit knows to multiply by (w * 0.2 * exposure).max(4.0).
                    compute_filters.push(GpuLayerFilter::MotionBlur {
                        dx_total: -rad.cos() * (exposure + 1.0),
                        dy_total: -rad.sin() * (exposure + 1.0),
                        samples: (*samples).clamp(3, 64),
                        kernel_kind: kernel_kind | 0x8000_0000,
                    });
                }
            }
            SceneFilter::LensCorrection {
                distortion,
                vignette,
                tca,
                center,
            } if distortion
                .iter()
                .chain(vignette.iter())
                .chain(tca.iter())
                .chain(center.iter())
                .all(|v| v.is_finite()) =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::LensCorrection {
                    distortion: *distortion,
                    vignette: *vignette,
                    tca: *tca,
                    center: *center,
                });
            }
            SceneFilter::FractalNoise {
                noise_type,
                fractal_type,
                contrast,
                brightness,
                complexity,
                scale_x,
                scale_y,
                evolution,
                seed,
                blend_mode,
                opacity,
            } if [
                *contrast,
                *brightness,
                *scale_x,
                *scale_y,
                *evolution,
                *opacity,
            ]
            .iter()
            .all(|v| v.is_finite()) =>
            {
                if !opts.capabilities.contains(
                    CapabilityFlags::PROCEDURAL_NOISE.union(CapabilityFlags::OFFSCREEN_COMPOSITE),
                ) {
                    return None;
                }
                gpu_blend_mode_code(*blend_mode)?;
                compute_filters.push(GpuLayerFilter::FractalNoise {
                    config: crate::vfx::FractalNoise {
                        noise_type: *noise_type,
                        fractal_type: *fractal_type,
                        contrast: *contrast,
                        brightness: *brightness,
                        complexity: *complexity,
                        scale_x: *scale_x,
                        scale_y: *scale_y,
                        evolution: *evolution,
                        seed: *seed,
                    },
                    opacity: opacity.clamp(0.0, 1.0),
                    blend_mode: *blend_mode,
                });
            }
            SceneFilter::DisplacementMap {
                channel_x,
                channel_y,
                max_horizontal,
                max_vertical,
                wrap_mode,
                map_source,
                map_width,
                map_height,
            } if max_horizontal.is_finite() && max_vertical.is_finite() => {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let ch_code = |c: crate::vfx::DisplacementChannel| match c {
                    crate::vfx::DisplacementChannel::Red => 0,
                    crate::vfx::DisplacementChannel::Green => 1,
                    crate::vfx::DisplacementChannel::Blue => 2,
                    crate::vfx::DisplacementChannel::Alpha => 3,
                    crate::vfx::DisplacementChannel::Luminance => 4,
                };
                let (has_map, packed_pairs) = match map_source {
                    Some(bytes) if bytes.len() >= 4 && bytes.len() <= 4 * 1024 * 1024 => {
                        let mut pairs = Vec::with_capacity(bytes.len() / 2);
                        for chunk in bytes.chunks_exact(2) {
                            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
                            pairs.push(f32::from(u));
                        }
                        (true, pairs)
                    }
                    Some(_) => return None,
                    None => (false, Vec::new()),
                };
                compute_filters.push(GpuLayerFilter::DisplacementMap {
                    map_w: *map_width,
                    map_h: *map_height,
                    channel_x: ch_code(*channel_x),
                    channel_y: ch_code(*channel_y),
                    wrap: u32::from(*wrap_mode == crate::vfx::DisplacementWrap::Wrap),
                    max_h: *max_horizontal,
                    max_v: *max_vertical,
                    has_map,
                    packed_pairs,
                });
            }
            SceneFilter::OpticalGlow {
                threshold,
                radius,
                intensity,
                anamorphic_ratio,
                tint,
                blend_mode,
            } if threshold.is_finite()
                && radius.is_finite()
                && intensity.is_finite()
                && anamorphic_ratio.is_finite() =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                let tint_f = match tint {
                    Some(c) => [
                        f32::from(c[0]) / 255.0,
                        f32::from(c[1]) / 255.0,
                        f32::from(c[2]) / 255.0,
                        f32::from(c[3]) / 255.0,
                    ],
                    None => [1.0, 1.0, 1.0, 1.0],
                };
                compute_filters.push(GpuLayerFilter::OpticalGlow {
                    threshold: threshold.clamp(0.0, 0.999),
                    radius: radius.clamp(1.0, 200.0),
                    intensity: intensity.max(0.0),
                    anamorphic_ratio: anamorphic_ratio.clamp(0.1, 10.0),
                    tint: tint_f,
                    blend_screen: *blend_mode == crate::vfx::GlowBlendMode::Screen,
                });
            }
            SceneFilter::FilmEmulation {
                grain_amount,
                grain_size,
                grain_roughness,
                grain_seed,
                halation_intensity,
                halation_threshold,
                halation_radius,
                halation_color,
            } if grain_amount.is_finite()
                && grain_size.is_finite()
                && grain_roughness.is_finite()
                && halation_intensity.is_finite()
                && halation_threshold.is_finite()
                && halation_radius.is_finite() =>
            {
                if !opts
                    .capabilities
                    .contains(CapabilityFlags::EXTENDED_KERNELS)
                {
                    return None;
                }
                compute_filters.push(GpuLayerFilter::FilmEmulation {
                    grain_amount: *grain_amount,
                    grain_size: *grain_size,
                    grain_roughness: *grain_roughness,
                    grain_seed: *grain_seed,
                    halation_intensity: *halation_intensity,
                    halation_threshold: *halation_threshold,
                    halation_radius: *halation_radius,
                    halation_color: [
                        f32::from(halation_color[0]) / 255.0,
                        f32::from(halation_color[1]) / 255.0,
                        f32::from(halation_color[2]) / 255.0,
                        f32::from(halation_color[3]) / 255.0,
                    ],
                });
            }
            _ => return None,
        }
    }
    // Opacity is cheapest at the final composite, and linear filters give the
    // same result either way. It stays in place only ahead of a filter that
    // reads pixel values, such as a glow threshold.
    let keep = compute_filters
        .iter()
        .rposition(|f| {
            matches!(
                f,
                GpuLayerFilter::Color { .. }
                    | GpuLayerFilter::Lut3D(_)
                    | GpuLayerFilter::SurfaceBlur { .. }
                    | GpuLayerFilter::Sharpen { .. }
                    | GpuLayerFilter::OpticalGlow { .. }
                    | GpuLayerFilter::FilmEmulation { .. }
                    | GpuLayerFilter::FractalNoise { .. }
            )
        })
        .unwrap_or(0);
    let mut filter_opacity = 1.0_f32;
    let mut index = 0;
    compute_filters.retain(|f| {
        let hoist = index >= keep;
        index += 1;
        match f {
            GpuLayerFilter::Opacity(amount) if hoist => {
                filter_opacity *= amount;
                false
            }
            _ => true,
        }
    });
    Some((filter_opacity, compute_filters))
}

fn gpu_inline_blend_children(nodes: &[SceneNode]) -> bool {
    nodes.iter().all(|node| match node {
        SceneNode::Rect { .. }
        | SceneNode::Circle { .. }
        | SceneNode::Path { .. }
        | SceneNode::LinearGradient { .. }
        | SceneNode::RadialGradient { .. }
        | SceneNode::Text { .. } => true,
        SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
            gpu_inline_blend_children(children)
        }
        _ => false,
    })
}

fn nodes_contain_fractal_noise(nodes: &[SceneNode]) -> bool {
    nodes.iter().any(|n| match n {
        SceneNode::FractalNoise { .. } => true,
        SceneNode::Group { children, .. }
        | SceneNode::NullObject { children, .. }
        | SceneNode::Layer { children, .. } => nodes_contain_fractal_noise(children),
        _ => false,
    })
}

/// Ensure every child (and any nested layer) can compile cleanly in the single
/// offscreen `Raster2D` pass without silently degrading to CPU fallback.
fn gpu_offscreen_children_supported(nodes: &[SceneNode], opts: &LowerOptions) -> bool {
    let has_noise = nodes_contain_fractal_noise(nodes);
    if has_noise
        && !opts
            .capabilities
            .contains(CapabilityFlags::PROCEDURAL_NOISE.union(CapabilityFlags::OFFSCREEN_COMPOSITE))
    {
        return false;
    }
    if !has_noise {
        let child_caps = required_capabilities_for_nodes(nodes);
        if child_caps.contains(CapabilityFlags::SHADER_PASS)
            || !child_caps.missing(opts.capabilities).is_empty()
        {
            return false;
        }
    }
    nodes.iter().all(|node| match node {
        SceneNode::FractalNoise {
            x,
            y,
            w,
            h,
            opacity,
            ..
        } => {
            opts.capabilities
                .contains(CapabilityFlags::PROCEDURAL_NOISE)
                && [*x, *y, *w, *h, *opacity].iter().all(|v| v.is_finite())
        }
        SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
            gpu_offscreen_children_supported(children, opts)
        }
        SceneNode::Layer {
            opacity,
            blend_mode,
            clip,
            mask,
            filters,
            shadow: None,
            children,
            ..
        } => {
            let child_has_noise = nodes_contain_fractal_noise(children);
            opacity.is_finite()
                && (0.0..=1.0).contains(opacity)
                && gpu_blend_mode_code(*blend_mode).is_some()
                && clip.is_none()
                && mask.is_none()
                && (if child_has_noise {
                    filters.is_empty()
                } else {
                    crate::render_ir::validate::layer_has_only_gpu_basic_effects(node)
                        && inline_effects_exact(filters, children)
                        && (if *blend_mode == BlendMode::Normal {
                            *opacity >= 1.0
                                || gpu_normal_texture_layer_supported(
                                    children,
                                    Transform::identity(),
                                )
                                || gpu_inline_blend_children(children)
                        } else {
                            filters.iter().all(|f| {
                                matches!(
                                    f,
                                    SceneFilter::Opacity { amount }
                                        if amount.is_finite() && (0.0..=1.0).contains(amount)
                                )
                            }) && gpu_inline_blend_children(children)
                        })
                })
                && gpu_offscreen_children_supported(children, opts)
        }
        SceneNode::Layer { .. } => false,
        other => {
            let c = required_capabilities_for_nodes(std::slice::from_ref(other));
            !c.contains(CapabilityFlags::SHADER_PASS) && c.missing(opts.capabilities).is_empty()
        }
    })
}

fn resolve_lut3d_for_gpu(cube_content: &str) -> Option<crate::lut3d::Lut3d> {
    let lut = if let Some(registered) = crate::lut3d::get(cube_content) {
        (*registered).clone()
    } else if cube_content.starts_with("3DMESH") || cube_content.contains("Mesh") {
        crate::lut3d::Lut3d::parse_3dl(cube_content).ok()?
    } else {
        crate::lut3d::Lut3d::parse_cube(cube_content).ok()?
    };
    if !(2..=MAX_GPU_LUT_SIZE).contains(&lut.size) {
        return None;
    }
    if lut
        .domain_min
        .iter()
        .chain(&lut.domain_max)
        .any(|v| !v.is_finite())
    {
        return None;
    }
    Some(lut)
}

enum ClipMaskNode {
    Node(Box<SceneNode>),
    Empty,
}

fn clip_to_mask_node(clip: &ClipRegion) -> Option<ClipMaskNode> {
    match clip {
        ClipRegion::Rect {
            x,
            y,
            w,
            h,
            corner_radius,
        } => {
            if ![*x, *y, *w, *h, *corner_radius]
                .iter()
                .all(|v| v.is_finite())
                || *corner_radius < 0.0
            {
                return None;
            }
            if *w <= 0.0 || *h <= 0.0 {
                return Some(ClipMaskNode::Empty);
            }
            Some(ClipMaskNode::Node(Box::new(SceneNode::Rect {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: *corner_radius,
            })))
        }
        ClipRegion::Path { d } => {
            crate::tiny_skia_backend::svgpath_to_tiny_skia(d)?;
            Some(ClipMaskNode::Node(Box::new(SceneNode::Path {
                d: d.clone(),
                fill: Some(Color::WHITE),
                stroke: None,
                stroke_width: 0.0,
                opacity: 1.0,
            })))
        }
    }
}

fn mask_mode_code(mode: crate::scene::MaskMode) -> f32 {
    match mode {
        crate::scene::MaskMode::Alpha => MASK_MODE_ALPHA,
        crate::scene::MaskMode::AlphaInverted => MASK_MODE_ALPHA_INVERTED,
        crate::scene::MaskMode::Luminance => MASK_MODE_LUMINANCE,
        crate::scene::MaskMode::LuminanceInverted => MASK_MODE_LUMINANCE_INVERTED,
    }
}

struct GpuShadowParts {
    offset_x: f32,
    offset_y: f32,
    blur_radius: u32,
    color: [f32; 4],
}

struct GpuOffscreenLayerParts<'a> {
    opacity: f32,
    blend_mode: BlendMode,
    filters: Vec<GpuLayerFilter>,
    shadow: Option<GpuShadowParts>,
    clip_node: Option<SceneNode>,
    mask: Option<(&'a [SceneNode], f32)>,
    children: &'a [SceneNode],
    outer_group: Option<GroupLink>,
}

struct GpuTrackMatteParts<'a> {
    target: &'a SceneNode,
    matte: &'a SceneNode,
    mode_code: f32,
}

fn gpu_track_matte_parts<'a>(
    node: &'a SceneNode,
    opts: &LowerOptions,
) -> Option<GpuTrackMatteParts<'a>> {
    if !opts
        .capabilities
        .contains(CapabilityFlags::EXTENDED_KERNELS.union(CapabilityFlags::OFFSCREEN_COMPOSITE))
    {
        return None;
    }
    let SceneNode::TrackMatte {
        target,
        matte,
        mode,
    } = node
    else {
        return None;
    };
    if !gpu_offscreen_children_supported(std::slice::from_ref(target.as_ref()), opts)
        || !gpu_offscreen_children_supported(std::slice::from_ref(matte.as_ref()), opts)
    {
        return None;
    }
    let mode_code = match mode {
        crate::scene::TrackMatteMode::Alpha => MASK_MODE_ALPHA,
        crate::scene::TrackMatteMode::AlphaInverted => MASK_MODE_ALPHA_INVERTED,
        crate::scene::TrackMatteMode::Luma => MASK_MODE_LUMINANCE,
        crate::scene::TrackMatteMode::LumaInverted => MASK_MODE_LUMINANCE_INVERTED,
    };
    Some(GpuTrackMatteParts {
        target: target.as_ref(),
        matte: matte.as_ref(),
        mode_code,
    })
}

/// Unified offscreen lowering for top-level layers needing:
/// - compute filters (`Blur`, `BoxBlur`, `Lut3D`, `ChromaticAberration`, chained, plus `Opacity`),
/// - drop shadow (`SceneShadow`),
/// - `clip` and/or `mask` (all 4 `MaskMode`s) applied after filtering,
/// - nested layers with opacity/effects,
/// - non-Normal blend modes over media/vector/clipped/masked children, or
/// - overlapping translucent texture layers anywhere in a scene.
fn gpu_offscreen_layer_parts<'a>(
    node: &'a SceneNode,
    opts: &LowerOptions,
) -> Option<GpuOffscreenLayerParts<'a>> {
    if !opts
        .capabilities
        .contains(CapabilityFlags::OFFSCREEN_COMPOSITE)
    {
        return None;
    }
    // Top-level Group/NullObject containing FractalNoise (multi-child or scaled/rotated).
    if let SceneNode::Group {
        transform,
        opacity,
        children,
    }
    | SceneNode::NullObject {
        transform,
        opacity,
        children,
        ..
    } = node
    {
        if opacity.is_finite()
            && (0.0..=1.0).contains(opacity)
            && nodes_contain_fractal_noise(children)
            && gpu_offscreen_children_supported(children, opts)
        {
            return Some(GpuOffscreenLayerParts {
                // Group opacity applies to each child, not to the composite.
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                filters: Vec::new(),
                shadow: None,
                clip_node: None,
                mask: None,
                children: children.as_slice(),
                outer_group: Some((*transform, *opacity)),
            });
        }
    }
    let SceneNode::Layer {
        opacity,
        blend_mode,
        clip,
        mask,
        mask_mode,
        filters,
        shadow,
        children,
        ..
    } = node
    else {
        return None;
    };
    if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
        return None;
    }
    gpu_blend_mode_code(*blend_mode)?;
    let (filter_opacity, mut compute_filters) = parse_gpu_layer_filters(filters, opts)?;

    let shadow_part = match shadow {
        Some(s) => {
            if !opts
                .capabilities
                .contains(CapabilityFlags::EXTENDED_KERNELS)
                || !s.blur_sigma.is_finite()
                || !(0.0..=100.0).contains(&s.blur_sigma)
                || !s.offset_x.is_finite()
                || !s.offset_y.is_finite()
            {
                return None;
            }
            Some(GpuShadowParts {
                offset_x: s.offset_x.round(),
                offset_y: s.offset_y.round(),
                blur_radius: (s.blur_sigma * 1.5).ceil().clamp(0.0, 128.0) as u32,
                color: [
                    f32::from(s.color.r) / 255.0,
                    f32::from(s.color.g) / 255.0,
                    f32::from(s.color.b) / 255.0,
                    f32::from(s.color.a) / 255.0,
                ],
            })
        }
        None => None,
    };

    // Colour filters that the single-pass rasterizer reproduces exactly do not need
    // a surface of their own.
    let has_color_filter = compute_filters
        .iter()
        .any(|f| matches!(f, GpuLayerFilter::Color { .. }));
    let has_compute_filter = if has_color_filter {
        !inline_effects_exact(filters, children)
            || compute_filters
                .iter()
                .any(|f| !matches!(f, GpuLayerFilter::Color { .. } | GpuLayerFilter::Opacity(_)))
    } else {
        !compute_filters.is_empty()
    };
    let has_shadow = shadow_part.is_some();
    let has_clip_or_mask = clip.is_some() || mask.is_some();
    let has_inverted_mask = matches!(
        mask_mode,
        crate::scene::MaskMode::AlphaInverted | crate::scene::MaskMode::LuminanceInverted
    );
    let mask_not_inline = mask.as_deref().is_some_and(|m| m.len() > 4);
    let has_noise = nodes_contain_fractal_noise(children)
        || mask.as_deref().is_some_and(nodes_contain_fractal_noise);
    let has_nested_layer = children
        .iter()
        .any(|c| matches!(c, SceneNode::Layer { .. }));
    let needs_offscreen = has_compute_filter
        || has_shadow
        || has_nested_layer
        || has_noise
        || if *blend_mode == BlendMode::Normal {
            (has_clip_or_mask && (has_inverted_mask || mask_not_inline))
                || (clip.is_some() && mask.is_some())
                || (*opacity < 1.0
                    && !gpu_normal_texture_layer_supported(children, Transform::identity())
                    && !gpu_inline_blend_children(children)
                    && children.iter().any(|child| {
                        matches!(
                            child,
                            SceneNode::Image { .. }
                                | SceneNode::Video { .. }
                                | SceneNode::Lottie { .. }
                                | SceneNode::Group { .. }
                        )
                    }))
        } else {
            has_clip_or_mask || !gpu_inline_blend_children(children)
        };
    if !needs_offscreen {
        return None;
    }
    if has_clip_or_mask
        && !opts
            .capabilities
            .contains(CapabilityFlags::EXTENDED_KERNELS)
    {
        return None;
    }
    if !gpu_offscreen_children_supported(children, opts) {
        return None;
    }

    let mut eff_opacity = opacity * filter_opacity;
    let clip_node = match clip {
        Some(c) => match clip_to_mask_node(c)? {
            ClipMaskNode::Node(n) => Some(*n),
            ClipMaskNode::Empty => {
                eff_opacity = 0.0;
                None
            }
        },
        None => None,
    };
    let mask_part = match mask {
        Some(mask_nodes) => {
            if mask_nodes.is_empty() && !has_inverted_mask {
                eff_opacity = 0.0;
                None
            } else {
                if !gpu_offscreen_children_supported(mask_nodes, opts) {
                    return None;
                }
                Some((mask_nodes.as_slice(), mask_mode_code(*mask_mode)))
            }
        }
        None => None,
    };

    for filter in &mut compute_filters {
        if let GpuLayerFilter::Color {
            class,
            filters,
            params,
        } = filter
        {
            *params = match class {
                ColorClass::Table => bake_channel_table(filters)?,
                ColorClass::Point => encode_point_ops(filters),
                ColorClass::Photo => match filters.first()? {
                    SceneFilter::PhotoFilter(params) => encode_photo_filter(params)?,
                    &SceneFilter::Matte { threshold, .. } => matte_values(threshold)?,
                    &SceneFilter::SurfaceBlur { radius, threshold } => {
                        encode_photo_filter(&rust_motion_algo::FilterParams::SurfaceBlur {
                            radius,
                            threshold,
                        })?
                    }
                    _ => return None,
                },
            };
        }
    }

    Some(GpuOffscreenLayerParts {
        opacity: eff_opacity,
        blend_mode: *blend_mode,
        filters: compute_filters,
        shadow: shadow_part,
        clip_node,
        mask: mask_part,
        children: children.as_slice(),
        outer_group: None,
    })
}

/// A top-level (or unwrapped nested) fractal noise node the executor can generate itself.
struct GpuNoiseParts {
    config: crate::vfx::FractalNoise,
    origin: [i32; 2],
    size: [u32; 2],
    opacity: f32,
    blend_mode: BlendMode,
    bounds: RectBounds,
}

struct GpuInvertedVectorShapeParts {
    path: rust_motion_doc::Path,
    fill: Option<Color>,
    stroke_color: Option<Color>,
    stroke_width: f32,
    opacity: f32,
}

fn gpu_inverted_vector_shape_parts(
    node: &SceneNode,
    opts: &LowerOptions,
) -> Option<GpuInvertedVectorShapeParts> {
    if !opts
        .capabilities
        .contains(CapabilityFlags::EXTENDED_KERNELS.union(CapabilityFlags::OFFSCREEN_COMPOSITE))
    {
        return None;
    }
    let SceneNode::VectorShape {
        path,
        fill,
        stroke_color,
        stroke_width,
        opacity,
    } = node
    else {
        return None;
    };
    if !path.inverted || !opacity.is_finite() || *opacity < 0.0 || !stroke_width.is_finite() {
        return None;
    }
    Some(GpuInvertedVectorShapeParts {
        path: path.clone(),
        fill: *fill,
        stroke_color: *stroke_color,
        stroke_width: *stroke_width,
        // The reference saturates at full alpha, and a composite rejects more.
        opacity: opacity.min(1.0),
    })
}

/// Unwrap simple `Group` / `NullObject` / `Layer` wrappers around a single
/// `FractalNoise` node when the accumulated transform is a pure translation
/// and the blend mode is GPU-supported.
fn gpu_nested_noise_parts(
    node: &SceneNode,
    opts: &LowerOptions,
    canvas_w: u32,
    canvas_h: u32,
) -> Option<Option<GpuNoiseParts>> {
    let mut cur = node;
    let mut tx = 0.0_f32;
    let mut ty = 0.0_f32;
    let mut opacity = 1.0_f32;
    let mut blend_mode = BlendMode::Normal;
    let mut depth = 0usize;
    loop {
        match cur {
            SceneNode::FractalNoise { .. } => {
                if depth == 0 {
                    return None;
                }
                let inner = gpu_noise_parts(cur, opts, canvas_w, canvas_h)?;
                let Some(mut parts) = inner else {
                    return Some(None);
                };
                let shifted = [
                    parts.bounds.x + tx,
                    parts.bounds.y + ty,
                    parts.bounds.x + tx + parts.bounds.w,
                    parts.bounds.y + ty + parts.bounds.h,
                ];
                let Some(clipped) = clip_aabb_to_canvas(shifted, canvas_w, canvas_h) else {
                    return Some(None);
                };
                let orig_x = parts.bounds.x;
                let orig_y = parts.bounds.y;
                parts.origin = [
                    parts.origin[0] + (clipped.x - (orig_x + tx)).round() as i32,
                    parts.origin[1] + (clipped.y - (orig_y + ty)).round() as i32,
                ];
                parts.bounds = clipped;
                parts.opacity = (parts.opacity * opacity).clamp(0.0, 1.0);
                parts.blend_mode = blend_mode;
                return Some(Some(parts));
            }
            SceneNode::Group {
                transform,
                opacity: g_op,
                children,
            }
            | SceneNode::NullObject {
                transform,
                opacity: g_op,
                children,
                ..
            } if children.len() == 1
                && g_op.is_finite()
                && (0.0..=1.0).contains(g_op)
                && transform.scale_x == 1.0
                && transform.scale_y == 1.0
                && transform.rotate_deg == 0.0 =>
            {
                tx += transform.tx;
                ty += transform.ty;
                opacity *= g_op;
                cur = &children[0];
                depth += 1;
            }
            SceneNode::Layer {
                opacity: l_op,
                blend_mode: bm,
                clip: None,
                mask: None,
                filters,
                shadow: None,
                children,
                ..
            } if children.len() == 1
                && l_op.is_finite()
                && (0.0..=1.0).contains(l_op)
                && filters.is_empty()
                && gpu_blend_mode_code(*bm).is_some()
                && (blend_mode == BlendMode::Normal || *bm == BlendMode::Normal) =>
            {
                opacity *= l_op;
                if *bm != BlendMode::Normal {
                    blend_mode = *bm;
                }
                cur = &children[0];
                depth += 1;
            }
            _ => return None,
        }
    }
}

/// Whether drawing `nodes` reads what is already under them.
fn has_blend_layer(nodes: &[SceneNode]) -> bool {
    nodes.iter().any(|node| match node {
        SceneNode::Layer {
            blend_mode,
            children,
            ..
        } => *blend_mode != BlendMode::Normal || has_blend_layer(children),
        SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
            has_blend_layer(children)
        }
        _ => false,
    })
}

/// Draws `nodes` straight onto `target`. Blend layers read what is under them,
/// so they cannot go into a surface of their own.
fn blend_segment_pass(
    id: PassId,
    nodes: Vec<SceneNode>,
    target: ResourceId,
    after: PassId,
) -> PassNode {
    let required_capabilities = required_capabilities_for_nodes(&nodes);
    PassNode {
        id,
        label: "blend_segment".into(),
        op: PassOp::Raster2D {
            scene: Scene { nodes },
            clear: ClearOp::Load,
            path_mask: None,
        },
        reads: vec![target],
        writes: vec![target],
        order_deps: vec![after],
        required_capabilities,
    }
}

/// An enclosing group as `(transform, opacity)`, outermost first.
type GroupLink = (crate::scene::Transform2D, f32);

/// Draws `nodes` into the cleared resource `target` and returns the last pass.
///
/// Noise needs compute passes, so content that contains it is split into
/// several passes; everything else is a single raster pass.
#[allow(clippy::too_many_arguments)]
fn emit_scene_into(
    graph: &mut RenderGraph,
    nodes: &[SceneNode],
    groups: &[GroupLink],
    target: ResourceId,
    label: &str,
    canvas_w: u32,
    canvas_h: u32,
    msaa: u32,
    next_res_id: &mut u32,
    next_pass_id: &mut u32,
) -> PassId {
    let split = !groups.is_empty() || nodes_contain_fractal_noise(nodes);
    let scene_nodes = if split { Vec::new() } else { nodes.to_vec() };
    let required_capabilities = if split {
        CapabilityFlags::RASTER_2D_ANALYTIC
    } else {
        required_capabilities_for_nodes(nodes)
    };
    let pass = PassId(*next_pass_id);
    *next_pass_id += 1;
    graph.add_pass(PassNode {
        id: pass,
        label: label.into(),
        op: PassOp::Raster2D {
            scene: Scene { nodes: scene_nodes },
            clear: ClearOp::Clear(Color::TRANSPARENT),
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![target],
        order_deps: Vec::new(),
        required_capabilities,
    });
    if !split {
        return pass;
    }
    emit_nodes_with_noise_into(
        graph,
        nodes,
        groups,
        target,
        pass,
        canvas_w,
        canvas_h,
        msaa,
        next_res_id,
        next_pass_id,
    )
}

/// Emit `nodes` into `target_res` (already initialized to transparent), handling
/// any nested `FractalNoise` nodes (including rotated/scaled/multi-child
/// `Group`/`NullObject`/`Layer` subtrees) in exact authored order.
#[allow(clippy::too_many_arguments)]
fn emit_nodes_with_noise_into(
    graph: &mut RenderGraph,
    nodes: &[SceneNode],
    groups: &[GroupLink],
    target_res: ResourceId,
    mut last_dep: PassId,
    canvas_w: u32,
    canvas_h: u32,
    msaa: u32,
    next_res_id: &mut u32,
    next_pass_id: &mut u32,
) -> PassId {
    let flush_pending = |graph: &mut RenderGraph,
                         pending: &mut Vec<SceneNode>,
                         last_dep: &mut PassId,
                         next_res_id: &mut u32,
                         next_pass_id: &mut u32| {
        if pending.is_empty() {
            return;
        }
        // Wrap the batch in its enclosing groups again, so the raster pass
        // composes transforms and opacity exactly as for any other content.
        let wrapped =
            groups
                .iter()
                .rev()
                .fold(std::mem::take(pending), |children, (transform, opacity)| {
                    vec![SceneNode::Group {
                        transform: *transform,
                        opacity: *opacity,
                        children,
                    }]
                });
        if has_blend_layer(&wrapped) {
            let pass = PassId(*next_pass_id);
            *next_pass_id += 1;
            graph.add_pass(blend_segment_pass(pass, wrapped, target_res, *last_dep));
            *last_dep = pass;
            return;
        }
        let seg_res = graph.add_resource(color_output_desc(
            ResourceId(*next_res_id),
            "noise_sibling_seg",
            canvas_w,
            canvas_h,
            msaa,
            ResourceLifetime::Transient,
            TextureUsage::SAMPLED,
        ));
        *next_res_id += 1;
        let seg_caps = required_capabilities_for_nodes(&wrapped);
        let p_draw = PassId(*next_pass_id);
        *next_pass_id += 1;
        graph.add_pass(PassNode {
            id: p_draw,
            label: "noise_sibling_raster".into(),
            op: PassOp::Raster2D {
                scene: Scene { nodes: wrapped },
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: Vec::new(),
            writes: vec![seg_res],
            order_deps: Vec::new(),
            required_capabilities: seg_caps,
        });
        let p_comp = PassId(*next_pass_id);
        *next_pass_id += 1;
        graph.add_pass(PassNode {
            id: p_comp,
            label: "composite_noise_sibling".into(),
            op: PassOp::Composite {
                source: seg_res,
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                region: None,
            },
            reads: vec![seg_res, target_res],
            writes: vec![target_res],
            order_deps: vec![*last_dep, p_draw],
            required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
        });
        *last_dep = p_comp;
    };

    // The same composition order as the CPU renderer and the draw compiler.
    let acc_tf = groups
        .iter()
        .fold(Transform::identity(), |acc, (transform, _)| {
            acc.pre_concat(transform.to_tiny_skia())
        });
    let acc_opacity = groups
        .iter()
        .fold(1.0_f32, |acc, (_, opacity)| acc * opacity);

    let mut pending: Vec<SceneNode> = Vec::new();
    for node in nodes {
        match node {
            SceneNode::FractalNoise {
                x,
                y,
                w,
                h,
                noise_type,
                fractal_type,
                contrast,
                brightness,
                complexity,
                scale_x,
                scale_y,
                evolution,
                seed,
                opacity,
            } => {
                flush_pending(
                    graph,
                    &mut pending,
                    &mut last_dep,
                    next_res_id,
                    next_pass_id,
                );
                let eff_op = (acc_opacity * opacity).clamp(0.0, 1.0);
                if eff_op <= 0.0 || *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let size = [(w.round() as u32).max(1), (h.round() as u32).max(1)];
                let tf = acc_tf.pre_translate(x.round(), y.round());
                let noise_res = graph.add_resource(color_output_desc(
                    ResourceId(*next_res_id),
                    "nested_fractal_noise",
                    canvas_w,
                    canvas_h,
                    1,
                    ResourceLifetime::Transient,
                    TextureUsage::SAMPLED.union(TextureUsage::STORAGE),
                ));
                *next_res_id += 1;
                let p_noise = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_noise,
                    label: "nested_fractal_noise".into(),
                    op: PassOp::FractalNoise {
                        config: crate::vfx::FractalNoise {
                            noise_type: *noise_type,
                            fractal_type: *fractal_type,
                            contrast: *contrast,
                            brightness: *brightness,
                            complexity: *complexity,
                            scale_x: *scale_x,
                            scale_y: *scale_y,
                            evolution: *evolution,
                            seed: *seed,
                        },
                        origin: [0, 0],
                        size,
                        transform: Some([tf.sx, tf.ky, tf.kx, tf.sy, tf.tx, tf.ty]),
                    },
                    reads: Vec::new(),
                    writes: vec![noise_res],
                    order_deps: Vec::new(),
                    required_capabilities: CapabilityFlags::PROCEDURAL_NOISE,
                });
                let p_comp = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_comp,
                    label: "composite_nested_noise".into(),
                    op: PassOp::Composite {
                        source: noise_res,
                        opacity: eff_op,
                        blend_mode: BlendMode::Normal,
                        region: None,
                    },
                    reads: vec![noise_res, target_res],
                    writes: vec![target_res],
                    order_deps: vec![last_dep, p_noise],
                    required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                });
                last_dep = p_comp;
            }
            SceneNode::Group {
                transform,
                opacity,
                children,
            }
            | SceneNode::NullObject {
                transform,
                opacity,
                children,
                ..
            } if nodes_contain_fractal_noise(children) => {
                flush_pending(
                    graph,
                    &mut pending,
                    &mut last_dep,
                    next_res_id,
                    next_pass_id,
                );
                let mut child_groups = groups.to_vec();
                child_groups.push((*transform, *opacity));
                last_dep = emit_nodes_with_noise_into(
                    graph,
                    children,
                    &child_groups,
                    target_res,
                    last_dep,
                    canvas_w,
                    canvas_h,
                    msaa,
                    next_res_id,
                    next_pass_id,
                );
            }
            SceneNode::Layer {
                opacity,
                blend_mode,
                children,
                ..
            } if nodes_contain_fractal_noise(children) => {
                flush_pending(
                    graph,
                    &mut pending,
                    &mut last_dep,
                    next_res_id,
                    next_pass_id,
                );
                let sub_res = graph.add_resource(color_output_desc(
                    ResourceId(*next_res_id),
                    "nested_noise_layer",
                    canvas_w,
                    canvas_h,
                    msaa,
                    ResourceLifetime::Transient,
                    TextureUsage::SAMPLED,
                ));
                *next_res_id += 1;
                let p_init = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_init,
                    label: "nested_noise_layer_init".into(),
                    op: PassOp::Raster2D {
                        scene: Scene::new(),
                        clear: ClearOp::Clear(Color::TRANSPARENT),
                        path_mask: None,
                    },
                    reads: Vec::new(),
                    writes: vec![sub_res],
                    order_deps: Vec::new(),
                    required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
                });
                // The layer applies the inherited opacity when it is composited.
                let layer_groups: Vec<GroupLink> = groups
                    .iter()
                    .map(|(transform, _)| (*transform, 1.0))
                    .collect();
                let sub_dep = emit_nodes_with_noise_into(
                    graph,
                    children,
                    &layer_groups,
                    sub_res,
                    p_init,
                    canvas_w,
                    canvas_h,
                    msaa,
                    next_res_id,
                    next_pass_id,
                );
                let p_comp = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_comp,
                    label: "composite_nested_noise_layer".into(),
                    op: PassOp::Composite {
                        source: sub_res,
                        opacity: (acc_opacity * opacity).clamp(0.0, 1.0),
                        blend_mode: *blend_mode,
                        region: None,
                    },
                    reads: vec![sub_res, target_res],
                    writes: vec![target_res],
                    order_deps: vec![last_dep, sub_dep],
                    required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                });
                last_dep = p_comp;
            }
            other => {
                pending.push(other.clone());
            }
        }
    }
    flush_pending(
        graph,
        &mut pending,
        &mut last_dep,
        next_res_id,
        next_pass_id,
    );
    last_dep
}

/// `Some(None)` for a noise node that draws nothing on the canvas.
fn gpu_noise_parts(
    node: &SceneNode,
    opts: &LowerOptions,
    canvas_w: u32,
    canvas_h: u32,
) -> Option<Option<GpuNoiseParts>> {
    if !opts
        .capabilities
        .contains(CapabilityFlags::PROCEDURAL_NOISE.union(CapabilityFlags::OFFSCREEN_COMPOSITE))
    {
        return None;
    }
    let SceneNode::FractalNoise {
        x,
        y,
        w,
        h,
        noise_type,
        fractal_type,
        contrast,
        brightness,
        complexity,
        scale_x,
        scale_y,
        evolution,
        seed,
        opacity,
    } = node
    else {
        return None;
    };
    if ![*x, *y, *w, *h, *opacity].iter().all(|v| v.is_finite()) {
        return None;
    }
    if *w <= 0.0 || *h <= 0.0 || *opacity <= 0.0 {
        return Some(None);
    }
    // The CPU renderer draws a `w x h` image (rounded) at the rounded
    // position. `bounds` is that rectangle on the canvas; `origin` is where
    // the canvas clips its top-left corner off.
    let size = [(w.round() as u32).max(1), (h.round() as u32).max(1)];
    let (left, top) = (x.round() as i64, y.round() as i64);
    let x0 = left.clamp(0, i64::from(canvas_w));
    let y0 = top.clamp(0, i64::from(canvas_h));
    let x1 = (left + i64::from(size[0])).clamp(0, i64::from(canvas_w));
    let y1 = (top + i64::from(size[1])).clamp(0, i64::from(canvas_h));
    if x1 <= x0 || y1 <= y0 {
        return Some(None);
    }
    let bounds = RectBounds {
        x: x0 as f32,
        y: y0 as f32,
        w: (x1 - x0) as f32,
        h: (y1 - y0) as f32,
    };
    let origin = [(x0 - left) as i32, (y0 - top) as i32];
    Some(Some(GpuNoiseParts {
        config: crate::vfx::FractalNoise {
            noise_type: *noise_type,
            fractal_type: *fractal_type,
            contrast: *contrast,
            brightness: *brightness,
            complexity: *complexity,
            scale_x: *scale_x,
            scale_y: *scale_y,
            evolution: *evolution,
            seed: *seed,
        },
        origin,
        size,
        opacity: opacity.clamp(0.0, 1.0),
        blend_mode: BlendMode::Normal,
        bounds,
    }))
}

fn transformed_rect_bounds(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    transform: Transform,
) -> Option<[f32; 4]> {
    if ![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let mut corners = [
        tiny_skia::Point::from_xy(x, y),
        tiny_skia::Point::from_xy(x + w, y),
        tiny_skia::Point::from_xy(x, y + h),
        tiny_skia::Point::from_xy(x + w, y + h),
    ];
    for c in &mut corners {
        transform.map_point(c);
    }
    let min_x = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|p| p.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners
        .iter()
        .map(|p| p.y)
        .fold(f32::NEG_INFINITY, f32::max);
    if ![min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite())
        || max_x <= min_x
        || max_y <= min_y
    {
        return None;
    }
    Some([min_x, min_y, max_x, max_y])
}

fn union_aabb(a: Option<[f32; 4]>, b: [f32; 4]) -> [f32; 4] {
    match a {
        None => b,
        Some(a) => [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ],
    }
}

fn clip_aabb_to_canvas(box_xyxy: [f32; 4], canvas_w: u32, canvas_h: u32) -> Option<RectBounds> {
    let max_w = canvas_w as f32;
    let max_h = canvas_h as f32;
    let x0 = box_xyxy[0].floor().clamp(0.0, max_w);
    let y0 = box_xyxy[1].floor().clamp(0.0, max_h);
    let x1 = box_xyxy[2].ceil().clamp(0.0, max_w);
    let y1 = box_xyxy[3].ceil().clamp(0.0, max_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(RectBounds {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// Returns the conservative `[halo_x, halo_y]` expansion in pixels for a layer filter,
/// or `None` if the filter depends on global canvas coordinates or unbounded sampling.
fn filter_halo_px(filter: &SceneFilter) -> Option<[f32; 2]> {
    match filter {
        SceneFilter::Opacity { .. }
        | SceneFilter::TemporalDenoise { .. }
        | SceneFilter::Brightness { .. }
        | SceneFilter::Grayscale { .. }
        | SceneFilter::Contrast { .. }
        | SceneFilter::Saturation { .. }
        | SceneFilter::HueRotate { .. }
        | SceneFilter::Invert { .. }
        | SceneFilter::Tint { .. }
        | SceneFilter::Duotone { .. }
        | SceneFilter::ColorGrading { .. }
        | SceneFilter::ColorKey { .. }
        | SceneFilter::Curves { .. }
        | SceneFilter::Levels { .. }
        | SceneFilter::Vibrance { .. }
        | SceneFilter::ColorBalance { .. }
        | SceneFilter::Adjustment(_)
        | SceneFilter::Lut3D { .. } => Some([0.0, 0.0]),
        SceneFilter::Blur { sigma } => {
            if !sigma.is_finite() || !(0.0..=100.0).contains(sigma) {
                return None;
            }
            let r = (sigma * 1.5).ceil().clamp(0.0, 128.0);
            Some([r, r])
        }
        SceneFilter::BoxBlur { radius } => {
            if !radius.is_finite() || *radius < 0.0 {
                return None;
            }
            let r = radius.ceil();
            Some([r, r])
        }
        SceneFilter::SurfaceBlur { radius, .. } => {
            if !radius.is_finite() || *radius < 0.0 {
                return None;
            }
            let r = radius.ceil() + 1.0;
            Some([r, r])
        }
        SceneFilter::UnsharpMask { radius, .. }
        | SceneFilter::SmartSharpen { radius, .. }
        | SceneFilter::HighPass { radius } => {
            if !radius.is_finite() || *radius < 0.0 {
                return None;
            }
            let r = (radius * 3.0).ceil().max(1.0);
            Some([r, r])
        }
        SceneFilter::ChromaticAberration {
            offset_x,
            offset_y,
            angle_rad,
        } => {
            if !offset_x.is_finite() || !offset_y.is_finite() || !angle_rad.is_finite() {
                return None;
            }
            let cos_a = angle_rad.cos();
            let sin_a = angle_rad.sin();
            let dx = (offset_x * cos_a - offset_y * sin_a).abs().ceil() + 1.0;
            let dy = (offset_x * sin_a + offset_y * cos_a).abs().ceil() + 1.0;
            Some([dx, dy])
        }
        SceneFilter::DirectionalMotionBlur {
            angle_deg, length, ..
        } => {
            if !angle_deg.is_finite() || !length.is_finite() {
                return None;
            }
            let rad = angle_deg.to_radians();
            let len = length.abs();
            Some([
                (len * rad.cos().abs()).ceil() + 1.0,
                (len * rad.sin().abs()).ceil() + 1.0,
            ])
        }
        _ => None,
    }
}

/// Conservatively compute the canvas-space AABB of `nodes`, returning `None` if any node
/// has unknown bounds or reads the backdrop / global canvas coordinates.
/// Returns `Some(None)` when the nodes draw nothing (e.g. only audio).
fn isolatable_nodes_aabb(
    nodes: &[SceneNode],
    transform: Transform,
    canvas_w: u32,
    canvas_h: u32,
) -> Option<Option<[f32; 4]>> {
    let mut acc: Option<[f32; 4]> = None;
    for node in nodes {
        let node_box = match node {
            SceneNode::Audio { .. } => None,
            SceneNode::Rect {
                x,
                y,
                w,
                h,
                stroke,
                stroke_width,
                ..
            } => {
                // Default tiny-skia miter limit is 4.0, so a stroke extends up to 2x stroke_width.
                let pad = if stroke.is_some() && *stroke_width > 0.0 && stroke_width.is_finite() {
                    *stroke_width * 2.0
                } else {
                    0.0
                };
                Some(transformed_rect_bounds(
                    x - pad,
                    y - pad,
                    w + pad * 2.0,
                    h + pad * 2.0,
                    transform,
                )?)
            }
            SceneNode::Circle {
                cx,
                cy,
                r,
                stroke,
                stroke_width,
                ..
            } => {
                if !r.is_finite() || *r <= 0.0 {
                    None
                } else {
                    let pad = if stroke.is_some() && *stroke_width > 0.0 && stroke_width.is_finite()
                    {
                        *stroke_width * 0.5
                    } else {
                        0.0
                    };
                    let rad = *r + pad;
                    Some(transformed_rect_bounds(
                        cx - rad,
                        cy - rad,
                        rad * 2.0,
                        rad * 2.0,
                        transform,
                    )?)
                }
            }
            SceneNode::LinearGradient { x, y, w, h, .. }
            | SceneNode::Image { x, y, w, h, .. }
            | SceneNode::Video { x, y, w, h, .. }
            | SceneNode::Lottie { x, y, w, h, .. }
            | SceneNode::Gif { x, y, w, h, .. }
            | SceneNode::FractalNoise { x, y, w, h, .. }
            | SceneNode::Scene3D { x, y, w, h, .. } => {
                Some(transformed_rect_bounds(*x, *y, *w, *h, transform)?)
            }
            SceneNode::RadialGradient { cx, cy, r, .. } => {
                if !r.is_finite() || *r <= 0.0 {
                    None
                } else {
                    Some(transformed_rect_bounds(
                        cx - *r,
                        cy - *r,
                        *r * 2.0,
                        *r * 2.0,
                        transform,
                    )?)
                }
            }
            SceneNode::Group {
                transform: group_transform,
                children,
                ..
            } => isolatable_nodes_aabb(
                children,
                transform.pre_concat(group_transform.to_tiny_skia()),
                canvas_w,
                canvas_h,
            )?,
            SceneNode::NullObject { children, .. } => {
                isolatable_nodes_aabb(children, transform, canvas_w, canvas_h)?
            }
            SceneNode::Layer {
                opacity,
                blend_mode,
                clip,
                mask,
                filters,
                shadow,
                children,
                ..
            } => {
                if !opacity.is_finite()
                    || *blend_mode != BlendMode::Normal
                    || clip.is_some()
                    || mask.is_some()
                {
                    return None;
                }
                if *opacity <= 0.0 {
                    None
                } else {
                    let Some(child_box) =
                        isolatable_nodes_aabb(children, transform, canvas_w, canvas_h)?
                    else {
                        continue;
                    };
                    // Match tiny-skia: layer pixels are clipped to the canvas before filters/shadow.
                    let clipped = clip_aabb_to_canvas(child_box, canvas_w, canvas_h)?;
                    let mut hx = 0.0f32;
                    let mut hy = 0.0f32;
                    for filter in filters {
                        let [fhx, fhy] = filter_halo_px(filter)?;
                        hx += fhx;
                        hy += fhy;
                    }
                    let mut content_box = [
                        clipped.x - hx,
                        clipped.y - hy,
                        clipped.x + clipped.w + hx,
                        clipped.y + clipped.h + hy,
                    ];
                    if let Some(shadow) = shadow {
                        if !shadow.blur_sigma.is_finite()
                            || !(0.0..=100.0).contains(&shadow.blur_sigma)
                            || !shadow.offset_x.is_finite()
                            || !shadow.offset_y.is_finite()
                        {
                            return None;
                        }
                        let sr = (shadow.blur_sigma * 1.5).ceil().clamp(0.0, 128.0);
                        let ox = shadow.offset_x.round();
                        let oy = shadow.offset_y.round();
                        // Include both the pre-shift blur halo (so `make_shadow` sees the
                        // same edge taps inside the island as on the full canvas) and the
                        // post-shift destination box.
                        let shadow_unshifted = [
                            content_box[0] - sr,
                            content_box[1] - sr,
                            content_box[2] + sr,
                            content_box[3] + sr,
                        ];
                        let shadow_shifted = [
                            shadow_unshifted[0] + ox,
                            shadow_unshifted[1] + oy,
                            shadow_unshifted[2] + ox,
                            shadow_unshifted[3] + oy,
                        ];
                        content_box = union_aabb(Some(shadow_unshifted), shadow_shifted);
                    }
                    Some(content_box)
                }
            }
            _ => return None,
        };
        if let Some(b) = node_box {
            acc = Some(union_aabb(acc, b));
        }
    }
    Some(acc)
}

fn isolatable_cpu_node_bounds(
    node: &SceneNode,
    canvas_w: u32,
    canvas_h: u32,
) -> Option<RectBounds> {
    let raw = match node {
        SceneNode::FractalNoise { x, y, w, h, .. } | SceneNode::Scene3D { x, y, w, h, .. } => {
            transformed_rect_bounds(*x, *y, *w, *h, Transform::identity())?
        }
        SceneNode::Layer { .. } => isolatable_nodes_aabb(
            std::slice::from_ref(node),
            Transform::identity(),
            canvas_w,
            canvas_h,
        )??,
        _ => return None,
    };
    clip_aabb_to_canvas(raw, canvas_w, canvas_h)
}

fn color_output_desc(
    id: ResourceId,
    label: &str,
    width: u32,
    height: u32,
    sample_count: u32,
    lifetime: ResourceLifetime,
    extra_usage: TextureUsage,
) -> ResourceDesc {
    ResourceDesc {
        id,
        label: label.to_string(),
        width,
        height,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count,
        usage: TextureUsage::RENDER_TARGET
            .union(TextureUsage::COPY_SRC)
            .union(extra_usage),
        lifetime,
    }
}

/// Lower a 1.x [`Scene`] into a declarative [`RenderGraph`].
pub(crate) fn lower_scene_to_graph(
    scene: &Scene,
    config: &FrameConfig,
    opts: &LowerOptions,
) -> RenderGraph {
    let mut graph = RenderGraph::new(config.width, config.height);
    let msaa = if opts.msaa_samples == 4 { 4 } else { 1 };

    // 1. Dimensions exceeding the device texture limit must stay on CPU.
    if config.width > opts.max_texture_dimension_2d || config.height > opts.max_texture_dimension_2d
    {
        let out = graph.add_resource(color_output_desc(
            ResourceId(0),
            "frame_output",
            config.width,
            config.height,
            1,
            ResourceLifetime::Output,
            TextureUsage::CPU_READBACK,
        ));
        graph.set_output(out);
        graph.add_pass(PassNode {
            id: PassId(0),
            label: "cpu_oversized_frame".into(),
            op: PassOp::CpuIsland {
                scene: scene.clone(),
                bounds: None,
                reason: "frame dimensions exceed the GPU texture limit".into(),
            },
            reads: Vec::new(),
            writes: vec![out],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::CPU_ISLAND,
        });
        return graph;
    }

    // 2. Pure shader-node scene.
    if !scene.nodes.is_empty()
        && scene
            .nodes
            .iter()
            .all(|node| matches!(node, SceneNode::Shader { .. }))
        && opts.capabilities.contains(CapabilityFlags::SHADER_PASS)
    {
        let out = graph.add_resource(color_output_desc(
            ResourceId(0),
            "shader_output",
            config.width,
            config.height,
            1,
            ResourceLifetime::Output,
            TextureUsage::CPU_READBACK,
        ));
        graph.set_output(out);
        for (idx, node) in scene.nodes.iter().enumerate() {
            let SceneNode::Shader {
                x,
                y,
                w,
                h,
                source,
                time,
                params,
                opacity,
            } = node
            else {
                unreachable!();
            };
            graph.add_pass(PassNode {
                id: PassId(idx as u32),
                label: format!("shader_{idx}"),
                op: PassOp::Shader {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    source: source.clone(),
                    time: *time,
                    params: *params,
                    opacity: *opacity,
                    clear: if idx == 0 {
                        ClearOp::Clear(Color::TRANSPARENT)
                    } else {
                        ClearOp::Load
                    },
                },
                reads: if idx == 0 { Vec::new() } else { vec![out] },
                writes: vec![out],
                order_deps: Vec::new(),
                required_capabilities: CapabilityFlags::SHADER_PASS,
            });
        }
        return graph;
    }

    // 3. Trailing valid shader suffix after regular scene nodes.
    let trailing_shader_suffix_start = scene
        .nodes
        .iter()
        .position(|node| matches!(node, SceneNode::Shader { .. }))
        .filter(|start| {
            *start > 0
                && scene.nodes[*start..].iter().all(|node| {
                    matches!(
                        node,
                        SceneNode::Shader { x, y, w, h, source, opacity, .. }
                        if *opacity >= 0.0
                            && *opacity <= 1.0
                            && shader_inline_opacity_supported(source)
                            && *x >= 0.0
                            && *y >= 0.0
                            && *w > 0.0
                            && *h > 0.0
                            && *x + *w <= config.width as f32
                            && *y + *h <= config.height as f32
                    )
                })
        });

    // 4. Interleaved shaders (shader present, not a pure trailing suffix).
    if scene
        .nodes
        .iter()
        .any(|node| matches!(node, SceneNode::Shader { .. }))
        && trailing_shader_suffix_start.is_none()
        && opts.capabilities.contains(CapabilityFlags::SHADER_PASS)
    {
        let out = graph.add_resource(color_output_desc(
            ResourceId(0),
            "interleaved_output",
            config.width,
            config.height,
            msaa,
            ResourceLifetime::Output,
            TextureUsage::CPU_READBACK,
        ));
        graph.set_output(out);

        let mut regular_nodes = Vec::new();
        let mut next_pass_id = 0u32;
        let push_regular =
            |graph: &mut RenderGraph, nodes: Vec<SceneNode>, pass_id: &mut u32, out: ResourceId| {
                let pid = PassId(*pass_id);
                *pass_id += 1;
                let clear = if pid.0 == 0 {
                    ClearOp::Clear(Color::TRANSPARENT)
                } else {
                    ClearOp::Load
                };
                let caps = required_capabilities_for_nodes(&nodes);
                graph.add_pass(PassNode {
                    id: pid,
                    label: format!("raster_segment_{}", pid.0),
                    op: PassOp::Raster2D {
                        scene: Scene { nodes },
                        clear,
                        path_mask: None,
                    },
                    reads: if pid.0 == 0 { Vec::new() } else { vec![out] },
                    writes: vec![out],
                    order_deps: Vec::new(),
                    required_capabilities: caps,
                });
            };

        for node in &scene.nodes {
            if let SceneNode::Shader {
                x,
                y,
                w,
                h,
                source,
                time,
                params,
                opacity,
            } = node
            {
                if !regular_nodes.is_empty() {
                    push_regular(
                        &mut graph,
                        std::mem::take(&mut regular_nodes),
                        &mut next_pass_id,
                        out,
                    );
                }
                let pid = PassId(next_pass_id);
                next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: pid,
                    label: format!("shader_segment_{}", pid.0),
                    op: PassOp::Shader {
                        x: *x,
                        y: *y,
                        w: *w,
                        h: *h,
                        source: source.clone(),
                        time: *time,
                        params: *params,
                        opacity: *opacity,
                        clear: if pid.0 == 0 {
                            ClearOp::Clear(Color::TRANSPARENT)
                        } else {
                            ClearOp::Load
                        },
                    },
                    reads: if pid.0 == 0 { Vec::new() } else { vec![out] },
                    writes: vec![out],
                    order_deps: Vec::new(),
                    required_capabilities: CapabilityFlags::SHADER_PASS,
                });
            } else {
                regular_nodes.push(node.clone());
            }
        }
        if !regular_nodes.is_empty() {
            push_regular(&mut graph, regular_nodes, &mut next_pass_id, out);
        }
        return graph;
    }

    // 5. Trailing overlapping texture layer -> 3-pass offscreen composite graph.
    if trailing_shader_suffix_start.is_none()
        && opts
            .capabilities
            .contains(CapabilityFlags::OFFSCREEN_COMPOSITE)
    {
        if let Some((base_scene, layer_scene, layer_opacity)) =
            trailing_overlap_texture_layer(scene)
        {
            // Both sides become one raster pass each, which cannot run noise;
            // the partition below emits its compute pass instead.
            if !nodes_contain_fractal_noise(&base_scene.nodes)
                && !nodes_contain_fractal_noise(&layer_scene.nodes)
                && gpu_offscreen_children_supported(&base_scene.nodes, opts)
                && gpu_offscreen_children_supported(&layer_scene.nodes, opts)
            {
                let out = graph.add_resource(color_output_desc(
                    ResourceId(0),
                    "frame_output",
                    config.width,
                    config.height,
                    msaa,
                    ResourceLifetime::Output,
                    TextureUsage::CPU_READBACK,
                ));
                let layer_surf = graph.add_resource(color_output_desc(
                    ResourceId(1),
                    "offscreen_layer",
                    config.width,
                    config.height,
                    msaa,
                    ResourceLifetime::Transient,
                    TextureUsage::SAMPLED,
                ));
                graph.set_output(out);

                let base_caps = required_capabilities_for_nodes(&base_scene.nodes);
                let layer_caps = required_capabilities_for_nodes(&layer_scene.nodes);

                let p_base = graph.add_pass(PassNode {
                    id: PassId(0),
                    label: "base_scene".into(),
                    op: PassOp::Raster2D {
                        scene: base_scene,
                        clear: ClearOp::Clear(Color::TRANSPARENT),
                        path_mask: None,
                    },
                    reads: Vec::new(),
                    writes: vec![out],
                    order_deps: Vec::new(),
                    required_capabilities: base_caps,
                });
                let p_layer = graph.add_pass(PassNode {
                    id: PassId(1),
                    label: "overlap_layer".into(),
                    op: PassOp::Raster2D {
                        scene: layer_scene,
                        clear: ClearOp::Clear(Color::TRANSPARENT),
                        path_mask: None,
                    },
                    reads: Vec::new(),
                    writes: vec![layer_surf],
                    order_deps: Vec::new(),
                    required_capabilities: layer_caps,
                });
                graph.add_pass(PassNode {
                    id: PassId(2),
                    label: "composite_overlap_layer".into(),
                    op: PassOp::Composite {
                        source: layer_surf,
                        opacity: layer_opacity,
                        blend_mode: BlendMode::Normal,
                        region: None,
                    },
                    reads: vec![layer_surf, out],
                    writes: vec![out],
                    order_deps: vec![p_base, p_layer],
                    required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                });
                return graph;
            }
        }
    }

    // 6. Regular scene + optional trailing shader suffix.
    if let Some(suffix_start) = trailing_shader_suffix_start {
        if opts.capabilities.contains(CapabilityFlags::SHADER_PASS) {
            let out = graph.add_resource(color_output_desc(
                ResourceId(0),
                "frame_output",
                config.width,
                config.height,
                msaa,
                ResourceLifetime::Output,
                TextureUsage::CPU_READBACK,
            ));
            graph.set_output(out);
            let prefix_nodes = scene.nodes[..suffix_start].to_vec();
            let prefix_caps = required_capabilities_for_nodes(&prefix_nodes);
            graph.add_pass(PassNode {
                id: PassId(0),
                label: "main_scene".into(),
                op: PassOp::Raster2D {
                    scene: Scene {
                        nodes: prefix_nodes,
                    },
                    clear: ClearOp::Clear(Color::TRANSPARENT),
                    path_mask: None,
                },
                reads: Vec::new(),
                writes: vec![out],
                order_deps: Vec::new(),
                required_capabilities: prefix_caps,
            });
            for (offset, node) in scene.nodes[suffix_start..].iter().enumerate() {
                let SceneNode::Shader {
                    x,
                    y,
                    w,
                    h,
                    source,
                    time,
                    params,
                    opacity,
                } = node
                else {
                    unreachable!();
                };
                let pid = PassId((offset + 1) as u32);
                graph.add_pass(PassNode {
                    id: pid,
                    label: format!("shader_suffix_{offset}"),
                    op: PassOp::Shader {
                        x: *x,
                        y: *y,
                        w: *w,
                        h: *h,
                        source: source.clone(),
                        time: *time,
                        params: *params,
                        opacity: *opacity,
                        clear: ClearOp::Load,
                    },
                    reads: vec![out],
                    writes: vec![out],
                    order_deps: Vec::new(),
                    required_capabilities: CapabilityFlags::SHADER_PASS,
                });
            }
            return graph;
        }
    }

    // 7. Partition scenes with GPU compute blur layers and/or isolatable bounded CPU islands
    // (preserving painter order and falling back whole-frame if any node is non-isolatable).
    enum PartitionItem<'a> {
        GpuNode(&'a SceneNode),
        GpuOffscreenLayer(Box<GpuOffscreenLayerParts<'a>>),
        GpuTrackMatte(GpuTrackMatteParts<'a>),
        GpuInvertedVectorShape(GpuInvertedVectorShapeParts),
        CpuIsland {
            node: &'a SceneNode,
            bounds: RectBounds,
        },
        GpuNoise(GpuNoiseParts),
    }

    let mut items = Vec::with_capacity(scene.nodes.len());
    let mut has_offscreen_layer = false;
    let mut has_bounded_island = false;
    let mut has_gpu_noise = false;
    let mut gpu_node_count = 0usize;
    let mut non_isolatable = false;

    for node in &scene.nodes {
        if let Some(parts) = gpu_offscreen_layer_parts(node, opts) {
            has_offscreen_layer = true;
            if parts.opacity > 0.0 {
                items.push(PartitionItem::GpuOffscreenLayer(Box::new(parts)));
            }
        } else if let Some(parts) = gpu_track_matte_parts(node, opts) {
            has_offscreen_layer = true;
            items.push(PartitionItem::GpuTrackMatte(parts));
        } else if let Some(parts) = gpu_inverted_vector_shape_parts(node, opts) {
            has_offscreen_layer = true;
            if parts.opacity > 0.0 {
                items.push(PartitionItem::GpuInvertedVectorShape(parts));
            }
        } else {
            let node_caps = required_capabilities_for_nodes(std::slice::from_ref(node));
            if node_caps.missing(opts.capabilities).is_empty() {
                gpu_node_count += 1;
                items.push(PartitionItem::GpuNode(node));
            } else if let Some(parts) = gpu_noise_parts(node, opts, config.width, config.height)
                .or_else(|| gpu_nested_noise_parts(node, opts, config.width, config.height))
            {
                has_gpu_noise = true;
                if let Some(parts) = parts {
                    items.push(PartitionItem::GpuNoise(parts));
                }
            } else if opts
                .capabilities
                .contains(CapabilityFlags::OFFSCREEN_COMPOSITE.union(CapabilityFlags::CPU_ISLAND))
            {
                if let Some(bounds) = isolatable_cpu_node_bounds(node, config.width, config.height)
                {
                    has_bounded_island = true;
                    items.push(PartitionItem::CpuIsland { node, bounds });
                } else {
                    non_isolatable = true;
                    break;
                }
            } else {
                non_isolatable = true;
                break;
            }
        }
    }

    if !non_isolatable
        && (has_offscreen_layer || has_gpu_noise || (has_bounded_island && gpu_node_count > 0))
    {
        let out = graph.add_resource(color_output_desc(
            ResourceId(0),
            "frame_output",
            config.width,
            config.height,
            msaa,
            ResourceLifetime::Output,
            TextureUsage::CPU_READBACK,
        ));
        graph.set_output(out);

        let mut next_res_id = 1u32;
        let mut next_pass_id = 0u32;
        let mut output_initialized = false;
        let mut last_out_writer: Option<PassId> = None;
        let mut pending_gpu: Vec<SceneNode> = Vec::new();

        let ensure_output_initialized =
            |graph: &mut RenderGraph,
             output_initialized: &mut bool,
             last_out_writer: &mut Option<PassId>,
             next_pass_id: &mut u32| {
                if !*output_initialized {
                    let pid = PassId(*next_pass_id);
                    *next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: pid,
                        label: "clear_output".into(),
                        op: PassOp::Raster2D {
                            scene: Scene::new(),
                            clear: ClearOp::Clear(Color::TRANSPARENT),
                            path_mask: None,
                        },
                        reads: Vec::new(),
                        writes: vec![out],
                        order_deps: Vec::new(),
                        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
                    });
                    *output_initialized = true;
                    *last_out_writer = Some(pid);
                }
            };

        let flush_gpu = |graph: &mut RenderGraph,
                         pending: &mut Vec<SceneNode>,
                         output_initialized: &mut bool,
                         last_out_writer: &mut Option<PassId>,
                         next_res_id: &mut u32,
                         next_pass_id: &mut u32| {
            if pending.is_empty() {
                return;
            }
            let seg_nodes = std::mem::take(pending);
            let seg_caps = required_capabilities_for_nodes(&seg_nodes);
            if let Some(previous) =
                last_out_writer.filter(|_| *output_initialized && has_blend_layer(&seg_nodes))
            {
                let pass = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(blend_segment_pass(pass, seg_nodes, out, previous));
                *last_out_writer = Some(pass);
            } else if !*output_initialized {
                let pid = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: pid,
                    label: "gpu_base_segment".into(),
                    op: PassOp::Raster2D {
                        scene: Scene { nodes: seg_nodes },
                        clear: ClearOp::Clear(Color::TRANSPARENT),
                        path_mask: None,
                    },
                    reads: Vec::new(),
                    writes: vec![out],
                    order_deps: Vec::new(),
                    required_capabilities: seg_caps,
                });
                *output_initialized = true;
                *last_out_writer = Some(pid);
            } else {
                let seg_res = graph.add_resource(color_output_desc(
                    ResourceId(*next_res_id),
                    "gpu_segment",
                    config.width,
                    config.height,
                    msaa,
                    ResourceLifetime::Transient,
                    TextureUsage::SAMPLED,
                ));
                *next_res_id += 1;
                let p_draw = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_draw,
                    label: "gpu_segment_raster".into(),
                    op: PassOp::Raster2D {
                        scene: Scene { nodes: seg_nodes },
                        clear: ClearOp::Clear(Color::TRANSPARENT),
                        path_mask: None,
                    },
                    reads: Vec::new(),
                    writes: vec![seg_res],
                    order_deps: Vec::new(),
                    required_capabilities: seg_caps,
                });
                let p_comp = PassId(*next_pass_id);
                *next_pass_id += 1;
                graph.add_pass(PassNode {
                    id: p_comp,
                    label: "composite_gpu_segment".into(),
                    op: PassOp::Composite {
                        source: seg_res,
                        opacity: 1.0,
                        blend_mode: BlendMode::Normal,
                        region: None,
                    },
                    reads: vec![seg_res, out],
                    writes: vec![out],
                    order_deps: (*last_out_writer).into_iter().chain(Some(p_draw)).collect(),
                    required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                });
                *last_out_writer = Some(p_comp);
            }
        };

        for item in items {
            match item {
                PartitionItem::GpuNode(node) => {
                    pending_gpu.push(node.clone());
                }
                PartitionItem::GpuOffscreenLayer(parts) => {
                    let parts = *parts;
                    flush_gpu(
                        &mut graph,
                        &mut pending_gpu,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    ensure_output_initialized(
                        &mut graph,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_pass_id,
                    );
                    let mut cur_res = graph.add_resource(color_output_desc(
                        ResourceId(next_res_id),
                        "offscreen_layer_src",
                        config.width,
                        config.height,
                        msaa,
                        ResourceLifetime::Transient,
                        TextureUsage::SAMPLED,
                    ));
                    next_res_id += 1;
                    let mut cur_dep = emit_scene_into(
                        &mut graph,
                        parts.children,
                        parts.outer_group.as_slice(),
                        cur_res,
                        "offscreen_layer_raster",
                        config.width,
                        config.height,
                        msaa,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );

                    let wg = [config.width.div_ceil(8), config.height.div_ceil(8), 1];

                    // 1. Apply compute filters in exact authored order (matches CPU).
                    for filter in parts.filters {
                        match filter {
                            GpuLayerFilter::Color { class, params, .. } => {
                                let out_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "color_layer_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let pass = PassId(next_pass_id);
                                next_pass_id += 1;
                                let (label, kernel) = match class {
                                    ColorClass::Table => {
                                        ("compute_channel_table", KERNEL_CHANNEL_TABLE)
                                    }
                                    ColorClass::Point => {
                                        ("compute_point_color", KERNEL_POINT_COLOR)
                                    }
                                    ColorClass::Photo => {
                                        ("compute_photo_filter", KERNEL_PHOTO_FILTER)
                                    }
                                };
                                graph.add_pass(PassNode {
                                    id: pass,
                                    label: label.into(),
                                    op: PassOp::Compute {
                                        kernel: kernel.into(),
                                        workgroups: wg,
                                        params,
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![out_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = out_res;
                                cur_dep = pass;
                            }
                            GpuLayerFilter::Opacity(amount) => {
                                let faded = graph.add_resource(color_output_desc(
                                    ResourceId(next_res_id),
                                    "faded_layer",
                                    config.width,
                                    config.height,
                                    msaa,
                                    ResourceLifetime::Transient,
                                    TextureUsage::SAMPLED,
                                ));
                                next_res_id += 1;
                                let p_clear = emit_scene_into(
                                    &mut graph,
                                    &[],
                                    &[],
                                    faded,
                                    "faded_layer_clear",
                                    config.width,
                                    config.height,
                                    msaa,
                                    &mut next_res_id,
                                    &mut next_pass_id,
                                );
                                let p_fade = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_fade,
                                    label: "composite_filter_opacity".into(),
                                    op: PassOp::Composite {
                                        source: cur_res,
                                        opacity: amount,
                                        blend_mode: BlendMode::Normal,
                                        region: None,
                                    },
                                    reads: vec![cur_res, faded],
                                    writes: vec![faded],
                                    order_deps: vec![cur_dep, p_clear],
                                    required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                                });
                                cur_res = faded;
                                cur_dep = p_fade;
                            }
                            GpuLayerFilter::FractalNoise {
                                config: noise,
                                opacity,
                                blend_mode,
                            } => {
                                let noise_res = graph.add_resource(color_output_desc(
                                    ResourceId(next_res_id),
                                    "fractal_noise_surface",
                                    config.width,
                                    config.height,
                                    1,
                                    ResourceLifetime::Transient,
                                    TextureUsage::SAMPLED.union(TextureUsage::STORAGE),
                                ));
                                next_res_id += 1;
                                let p_noise = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_noise,
                                    label: "fractal_noise".into(),
                                    op: PassOp::FractalNoise {
                                        config: noise,
                                        origin: [0, 0],
                                        size: [config.width, config.height],
                                        transform: None,
                                    },
                                    reads: Vec::new(),
                                    writes: vec![noise_res],
                                    order_deps: Vec::new(),
                                    required_capabilities: CapabilityFlags::PROCEDURAL_NOISE,
                                });
                                // The noise is blended over a copy of the layer.
                                let noised = graph.add_resource(color_output_desc(
                                    ResourceId(next_res_id),
                                    "noised_layer",
                                    config.width,
                                    config.height,
                                    msaa,
                                    ResourceLifetime::Transient,
                                    TextureUsage::SAMPLED,
                                ));
                                next_res_id += 1;
                                let mut last = emit_scene_into(
                                    &mut graph,
                                    &[],
                                    &[],
                                    noised,
                                    "noised_layer_clear",
                                    config.width,
                                    config.height,
                                    msaa,
                                    &mut next_res_id,
                                    &mut next_pass_id,
                                );
                                for (label, source, opacity, blend_mode, ready) in [
                                    (
                                        "composite_noise_base",
                                        cur_res,
                                        1.0,
                                        BlendMode::Normal,
                                        cur_dep,
                                    ),
                                    (
                                        "composite_noise_over",
                                        noise_res,
                                        opacity,
                                        blend_mode,
                                        p_noise,
                                    ),
                                ] {
                                    let pass = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: pass,
                                        label: label.into(),
                                        op: PassOp::Composite {
                                            source,
                                            opacity,
                                            blend_mode,
                                            region: None,
                                        },
                                        reads: vec![source, noised],
                                        writes: vec![noised],
                                        order_deps: vec![ready, last],
                                        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                                    });
                                    last = pass;
                                }
                                cur_res = noised;
                                cur_dep = last;
                            }
                            GpuLayerFilter::BoxBlur {
                                radius,
                                edge_repeat,
                            } => {
                                let blur_h_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "blur_h".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let blur_v_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "blur_v".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let mut params = vec![radius as f32];
                                if edge_repeat {
                                    params.push(1.0);
                                }
                                let p_h = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_h,
                                    label: "compute_blur_h".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                                        workgroups: wg,
                                        params: params.clone(),
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![blur_h_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                let p_v = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_v,
                                    label: "compute_blur_v".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_SEPARABLE_BOX_BLUR_V.into(),
                                        workgroups: wg,
                                        params,
                                    },
                                    reads: vec![blur_h_res],
                                    writes: vec![blur_v_res],
                                    order_deps: vec![p_h],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = blur_v_res;
                                cur_dep = p_v;
                            }
                            GpuLayerFilter::Lut3D(params) => {
                                let lut_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "lut_layer_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_lut = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_lut,
                                    label: "compute_lut_3d".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_LUT_3D.into(),
                                        workgroups: wg,
                                        params,
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![lut_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = lut_res;
                                cur_dep = p_lut;
                            }
                            GpuLayerFilter::ChromaticAberration { dx, dy } => {
                                let ca_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "ca_layer_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_ca = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_ca,
                                    label: "compute_chromatic_aberration".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_CHROMATIC_ABERRATION.into(),
                                        workgroups: wg,
                                        params: vec![dx, dy],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![ca_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = ca_res;
                                cur_dep = p_ca;
                            }
                            GpuLayerFilter::Distort {
                                mode,
                                param0,
                                param1,
                            } => {
                                let dist_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "distort_layer_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_dist = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_dist,
                                    label: "compute_distort".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_DISTORT.into(),
                                        workgroups: wg,
                                        params: vec![mode, param0, param1],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![dist_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = dist_res;
                                cur_dep = p_dist;
                            }
                            GpuLayerFilter::SurfaceBlur { radius, threshold } => {
                                let sb_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "surface_blur_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_sb = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_sb,
                                    label: "compute_surface_blur".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_SURFACE_BLUR.into(),
                                        workgroups: wg,
                                        params: vec![radius as f32, threshold],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![sb_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = sb_res;
                                cur_dep = p_sb;
                            }
                            GpuLayerFilter::Sharpen {
                                sigma,
                                mode,
                                param0,
                                param1,
                            } => {
                                let (blur_res, blur_dep) = if sigma >= 0.05 {
                                    let gh_res = graph.add_resource(ResourceDesc {
                                        id: ResourceId(next_res_id),
                                        label: "gauss_h".into(),
                                        width: config.width,
                                        height: config.height,
                                        format: PixelFormat::Rgba8Unorm,
                                        color: ColorMetadata::srgb_premultiplied(),
                                        sample_count: 1,
                                        usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                        lifetime: ResourceLifetime::Transient,
                                    });
                                    next_res_id += 1;
                                    let gv_res = graph.add_resource(ResourceDesc {
                                        id: ResourceId(next_res_id),
                                        label: "gauss_v".into(),
                                        width: config.width,
                                        height: config.height,
                                        format: PixelFormat::Rgba8Unorm,
                                        color: ColorMetadata::srgb_premultiplied(),
                                        sample_count: 1,
                                        usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                        lifetime: ResourceLifetime::Transient,
                                    });
                                    next_res_id += 1;
                                    let p_gh = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_gh,
                                        label: "compute_gaussian_h".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_GAUSSIAN_BLUR.into(),
                                            workgroups: wg,
                                            params: vec![sigma, 0.0],
                                        },
                                        reads: vec![cur_res],
                                        writes: vec![gh_res],
                                        order_deps: vec![cur_dep],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let p_gv = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_gv,
                                        label: "compute_gaussian_v".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_GAUSSIAN_BLUR.into(),
                                            workgroups: wg,
                                            params: vec![sigma, 1.0],
                                        },
                                        reads: vec![gh_res],
                                        writes: vec![gv_res],
                                        order_deps: vec![p_gh],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    (gv_res, p_gv)
                                } else {
                                    (cur_res, cur_dep)
                                };
                                let sh_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "sharpen_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_sh = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_sh,
                                    label: "compute_sharpen_combine".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_SHARPEN_COMBINE.into(),
                                        workgroups: wg,
                                        params: vec![mode, param0, param1],
                                    },
                                    reads: vec![cur_res, blur_res],
                                    writes: vec![sh_res],
                                    order_deps: vec![cur_dep, blur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = sh_res;
                                cur_dep = p_sh;
                            }
                            GpuLayerFilter::RadialBlur {
                                amount,
                                spin,
                                center_x,
                                center_y,
                            } => {
                                let rb_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "radial_blur_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_rb = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_rb,
                                    label: "compute_radial_blur".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_RADIAL_BLUR.into(),
                                        workgroups: wg,
                                        params: vec![
                                            amount,
                                            if spin { 1.0 } else { 0.0 },
                                            center_x,
                                            center_y,
                                        ],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![rb_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = rb_res;
                                cur_dep = p_rb;
                            }
                            GpuLayerFilter::MotionBlur {
                                dx_total,
                                dy_total,
                                samples,
                                kernel_kind,
                            } => {
                                let is_camera = (kernel_kind & 0x8000_0000) != 0;
                                let kind = kernel_kind & 0x7fff_ffff;
                                let (dx, dy) = if is_camera {
                                    let cos_e = -dx_total;
                                    let sin_e = -dy_total;
                                    let mag = (cos_e * cos_e + sin_e * sin_e).sqrt().max(1e-6);
                                    let exposure = (mag - 1.0).clamp(0.0, 1.0);
                                    let len = (config.width as f32 * 0.2 * exposure).max(4.0);
                                    ((cos_e / mag) * len, (sin_e / mag) * len)
                                } else {
                                    (dx_total, dy_total)
                                };
                                let mb_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "motion_blur_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_mb = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_mb,
                                    label: "compute_motion_blur".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_MOTION_BLUR.into(),
                                        workgroups: wg,
                                        params: vec![dx, dy, samples as f32, kind as f32],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![mb_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = mb_res;
                                cur_dep = p_mb;
                            }
                            GpuLayerFilter::LensCorrection {
                                distortion,
                                vignette,
                                tca,
                                center,
                            } => {
                                let lc_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "lens_correction_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let p_lc = PassId(next_pass_id);
                                next_pass_id += 1;
                                let mut params = Vec::with_capacity(11);
                                params.extend_from_slice(&distortion);
                                params.extend_from_slice(&vignette);
                                params.extend_from_slice(&tca);
                                params.extend_from_slice(&center);
                                graph.add_pass(PassNode {
                                    id: p_lc,
                                    label: "compute_lens_correction".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_LENS_CORRECTION.into(),
                                        workgroups: wg,
                                        params,
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![lc_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = lc_res;
                                cur_dep = p_lc;
                            }
                            GpuLayerFilter::DisplacementMap {
                                map_w,
                                map_h,
                                channel_x,
                                channel_y,
                                wrap,
                                max_h,
                                max_v,
                                has_map,
                                packed_pairs,
                            } => {
                                let dm_res = graph.add_resource(ResourceDesc {
                                    id: ResourceId(next_res_id),
                                    label: "displacement_map_out".into(),
                                    width: config.width,
                                    height: config.height,
                                    format: PixelFormat::Rgba8Unorm,
                                    color: ColorMetadata::srgb_premultiplied(),
                                    sample_count: 1,
                                    usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                    lifetime: ResourceLifetime::Transient,
                                });
                                next_res_id += 1;
                                let eff_mw = if map_w > 0 { map_w } else { config.width };
                                let eff_mh = if map_h > 0 { map_h } else { config.height };
                                let mut params = Vec::with_capacity(
                                    DISPLACEMENT_HEADER_LEN + packed_pairs.len(),
                                );
                                params.extend_from_slice(&[
                                    eff_mw as f32,
                                    eff_mh as f32,
                                    channel_x as f32,
                                    channel_y as f32,
                                    wrap as f32,
                                    max_h,
                                    max_v,
                                    if has_map { 1.0 } else { 0.0 },
                                ]);
                                params.extend_from_slice(&packed_pairs);
                                let p_dm = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_dm,
                                    label: "compute_displacement_map".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_DISPLACEMENT_MAP.into(),
                                        workgroups: wg,
                                        params,
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![dm_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = dm_res;
                                cur_dep = p_dm;
                            }
                            GpuLayerFilter::OpticalGlow {
                                threshold,
                                radius,
                                intensity,
                                anamorphic_ratio,
                                tint,
                                blend_screen,
                            } => {
                                let make_surf =
                                    |graph: &mut RenderGraph,
                                     next_res_id: &mut u32,
                                     label: &str| {
                                        let id = ResourceId(*next_res_id);
                                        *next_res_id += 1;
                                        graph.add_resource(ResourceDesc {
                                            id,
                                            label: label.into(),
                                            width: config.width,
                                            height: config.height,
                                            format: PixelFormat::Rgba8Unorm,
                                            color: ColorMetadata::srgb_premultiplied(),
                                            sample_count: 1,
                                            usage: TextureUsage::STORAGE
                                                .union(TextureUsage::SAMPLED),
                                            lifetime: ResourceLifetime::Transient,
                                        })
                                    };
                                let hi_res = make_surf(&mut graph, &mut next_res_id, "glow_hi");
                                let p_hi = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_hi,
                                    label: "compute_optical_glow_extract".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_OPTICAL_GLOW_EXTRACT.into(),
                                        workgroups: wg,
                                        params: vec![threshold],
                                    },
                                    reads: vec![cur_res],
                                    writes: vec![hi_res],
                                    order_deps: vec![cur_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });

                                let mut acc_res = hi_res;
                                let mut acc_dep = p_hi;
                                let octaves = [
                                    (1.0f32, 1.0f32),
                                    (2.0f32, 0.5f32),
                                    (4.0f32, 0.25f32),
                                    (8.0f32, 0.125f32),
                                ];
                                for (idx, &(scale, weight)) in octaves.iter().enumerate() {
                                    let rx = ((radius * scale * anamorphic_ratio).round() as u32)
                                        .clamp(1, config.width.saturating_sub(1).max(1));
                                    let ry = ((radius * scale / anamorphic_ratio).round() as u32)
                                        .clamp(1, config.height.saturating_sub(1).max(1));
                                    let bh_res = make_surf(&mut graph, &mut next_res_id, "glow_bh");
                                    let p_bh = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_bh,
                                        label: "compute_glow_blur_h".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                                            workgroups: wg,
                                            params: vec![rx as f32],
                                        },
                                        reads: vec![hi_res],
                                        writes: vec![bh_res],
                                        order_deps: vec![p_hi],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let bv_res = make_surf(&mut graph, &mut next_res_id, "glow_bv");
                                    let p_bv = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_bv,
                                        label: "compute_glow_blur_v".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_SEPARABLE_BOX_BLUR_V.into(),
                                            workgroups: wg,
                                            params: vec![ry as f32],
                                        },
                                        reads: vec![bh_res],
                                        writes: vec![bv_res],
                                        order_deps: vec![p_bh],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let next_acc =
                                        make_surf(&mut graph, &mut next_res_id, "glow_acc");
                                    let p_acc = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_acc,
                                        label: "compute_optical_glow_acc".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_OPTICAL_GLOW_ACC.into(),
                                            workgroups: wg,
                                            params: vec![weight, if idx == 0 { 1.0 } else { 0.0 }],
                                        },
                                        reads: vec![acc_res, bv_res],
                                        writes: vec![next_acc],
                                        order_deps: vec![acc_dep, p_bv],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    acc_res = next_acc;
                                    acc_dep = p_acc;
                                }

                                let out_res =
                                    make_surf(&mut graph, &mut next_res_id, "optical_glow_out");
                                let p_blend = PassId(next_pass_id);
                                next_pass_id += 1;
                                graph.add_pass(PassNode {
                                    id: p_blend,
                                    label: "compute_optical_glow_blend".into(),
                                    op: PassOp::Compute {
                                        kernel: KERNEL_OPTICAL_GLOW_BLEND.into(),
                                        workgroups: wg,
                                        params: vec![
                                            intensity,
                                            if blend_screen { 1.0 } else { 0.0 },
                                            tint[0],
                                            tint[1],
                                            tint[2],
                                            tint[3],
                                        ],
                                    },
                                    reads: vec![cur_res, acc_res],
                                    writes: vec![out_res],
                                    order_deps: vec![cur_dep, acc_dep],
                                    required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                });
                                cur_res = out_res;
                                cur_dep = p_blend;
                            }
                            GpuLayerFilter::FilmEmulation {
                                grain_amount,
                                grain_size,
                                grain_roughness,
                                grain_seed,
                                halation_intensity,
                                halation_threshold,
                                halation_radius,
                                halation_color,
                            } => {
                                let make_surf =
                                    |graph: &mut RenderGraph,
                                     next_res_id: &mut u32,
                                     label: &str| {
                                        let id = ResourceId(*next_res_id);
                                        *next_res_id += 1;
                                        graph.add_resource(ResourceDesc {
                                            id,
                                            label: label.into(),
                                            width: config.width,
                                            height: config.height,
                                            format: PixelFormat::Rgba8Unorm,
                                            color: ColorMetadata::srgb_premultiplied(),
                                            sample_count: 1,
                                            usage: TextureUsage::STORAGE
                                                .union(TextureUsage::SAMPLED),
                                            lifetime: ResourceLifetime::Transient,
                                        })
                                    };
                                if halation_intensity > 0.0 && halation_radius > 0.5 {
                                    let hi_res =
                                        make_surf(&mut graph, &mut next_res_id, "halation_hi");
                                    let bh_res =
                                        make_surf(&mut graph, &mut next_res_id, "halation_bh");
                                    let bv_res =
                                        make_surf(&mut graph, &mut next_res_id, "halation_bv");
                                    let out_res =
                                        make_surf(&mut graph, &mut next_res_id, "halation_out");
                                    let r_int = halation_radius.clamp(1.0, 100.0).round();
                                    let p_hi = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_hi,
                                        label: "compute_halation_extract".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_HALATION_EXTRACT.into(),
                                            workgroups: wg,
                                            params: vec![halation_threshold.clamp(0.0, 1.0)],
                                        },
                                        reads: vec![cur_res],
                                        writes: vec![hi_res],
                                        order_deps: vec![cur_dep],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let p_bh = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_bh,
                                        label: "compute_halation_blur_h".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_HALATION_BLUR.into(),
                                            workgroups: wg,
                                            params: vec![r_int, 0.0],
                                        },
                                        reads: vec![hi_res],
                                        writes: vec![bh_res],
                                        order_deps: vec![p_hi],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let p_bv = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_bv,
                                        label: "compute_halation_blur_v".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_HALATION_BLUR.into(),
                                            workgroups: wg,
                                            params: vec![r_int, 1.0],
                                        },
                                        reads: vec![bh_res],
                                        writes: vec![bv_res],
                                        order_deps: vec![p_bh],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    let p_bl = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_bl,
                                        label: "compute_halation_blend".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_HALATION_BLEND.into(),
                                            workgroups: wg,
                                            params: vec![
                                                halation_intensity.clamp(0.0, 2.0),
                                                halation_color[0],
                                                halation_color[1],
                                                halation_color[2],
                                                halation_color[3],
                                            ],
                                        },
                                        reads: vec![cur_res, bv_res],
                                        writes: vec![out_res],
                                        order_deps: vec![cur_dep, p_bv],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    cur_res = out_res;
                                    cur_dep = p_bl;
                                }
                                if grain_amount > 0.0 {
                                    let fg_res =
                                        make_surf(&mut graph, &mut next_res_id, "film_grain_out");
                                    let p_fg = PassId(next_pass_id);
                                    next_pass_id += 1;
                                    graph.add_pass(PassNode {
                                        id: p_fg,
                                        label: "compute_film_grain".into(),
                                        op: PassOp::Compute {
                                            kernel: KERNEL_FILM_GRAIN.into(),
                                            workgroups: wg,
                                            params: vec![
                                                grain_amount,
                                                grain_size,
                                                grain_roughness,
                                                // `f32` holds 16 bits exactly.
                                                (grain_seed & 0xffff) as f32,
                                                (grain_seed >> 16) as f32,
                                            ],
                                        },
                                        reads: vec![cur_res],
                                        writes: vec![fg_res],
                                        order_deps: vec![cur_dep],
                                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                                    });
                                    cur_res = fg_res;
                                    cur_dep = p_fg;
                                }
                            }
                        }
                    }

                    // 2. Apply clip mask after filters (matches CPU order).
                    if let Some(clip_node) = parts.clip_node {
                        let clip_res = graph.add_resource(color_output_desc(
                            ResourceId(next_res_id),
                            "offscreen_clip_mask",
                            config.width,
                            config.height,
                            msaa,
                            ResourceLifetime::Transient,
                            TextureUsage::SAMPLED,
                        ));
                        next_res_id += 1;
                        let p_clip = PassId(next_pass_id);
                        next_pass_id += 1;
                        let clip_caps =
                            required_capabilities_for_nodes(std::slice::from_ref(&clip_node));
                        graph.add_pass(PassNode {
                            id: p_clip,
                            label: "offscreen_clip_raster".into(),
                            op: PassOp::Raster2D {
                                scene: Scene {
                                    nodes: vec![clip_node],
                                },
                                clear: ClearOp::Clear(Color::TRANSPARENT),
                                path_mask: None,
                            },
                            reads: Vec::new(),
                            writes: vec![clip_res],
                            order_deps: Vec::new(),
                            required_capabilities: clip_caps,
                        });
                        let clipped_res = graph.add_resource(ResourceDesc {
                            id: ResourceId(next_res_id),
                            label: "offscreen_clipped".into(),
                            width: config.width,
                            height: config.height,
                            format: PixelFormat::Rgba8Unorm,
                            color: ColorMetadata::srgb_premultiplied(),
                            sample_count: 1,
                            usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                            lifetime: ResourceLifetime::Transient,
                        });
                        next_res_id += 1;
                        let p_apply = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_apply,
                            label: "compute_apply_clip".into(),
                            op: PassOp::Compute {
                                kernel: KERNEL_APPLY_MASK.into(),
                                workgroups: wg,
                                params: vec![MASK_MODE_ALPHA],
                            },
                            reads: vec![cur_res, clip_res],
                            writes: vec![clipped_res],
                            order_deps: vec![cur_dep, p_clip],
                            required_capabilities: CapabilityFlags::COMPUTE_PASS,
                        });
                        cur_res = clipped_res;
                        cur_dep = p_apply;
                    }

                    // 3. Apply layer mask after clip (matches CPU order).
                    if let Some((mask_nodes, mode_code)) = parts.mask {
                        let mask_res = graph.add_resource(color_output_desc(
                            ResourceId(next_res_id),
                            "offscreen_layer_mask",
                            config.width,
                            config.height,
                            msaa,
                            ResourceLifetime::Transient,
                            TextureUsage::SAMPLED,
                        ));
                        next_res_id += 1;
                        let p_mask = emit_scene_into(
                            &mut graph,
                            mask_nodes,
                            &[],
                            mask_res,
                            "offscreen_mask_raster",
                            config.width,
                            config.height,
                            msaa,
                            &mut next_res_id,
                            &mut next_pass_id,
                        );
                        let masked_res = graph.add_resource(ResourceDesc {
                            id: ResourceId(next_res_id),
                            label: "offscreen_masked".into(),
                            width: config.width,
                            height: config.height,
                            format: PixelFormat::Rgba8Unorm,
                            color: ColorMetadata::srgb_premultiplied(),
                            sample_count: 1,
                            usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                            lifetime: ResourceLifetime::Transient,
                        });
                        next_res_id += 1;
                        let p_apply = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_apply,
                            label: "compute_apply_mask".into(),
                            op: PassOp::Compute {
                                kernel: KERNEL_APPLY_MASK.into(),
                                workgroups: wg,
                                params: vec![mode_code],
                            },
                            reads: vec![cur_res, mask_res],
                            writes: vec![masked_res],
                            order_deps: vec![cur_dep, p_mask],
                            required_capabilities: CapabilityFlags::COMPUTE_PASS,
                        });
                        cur_res = masked_res;
                        cur_dep = p_apply;
                    }

                    // 4. Composite optional drop shadow beneath the layer (matches CPU).
                    if let Some(shadow) = parts.shadow {
                        let tint_res = graph.add_resource(ResourceDesc {
                            id: ResourceId(next_res_id),
                            label: "shadow_tint".into(),
                            width: config.width,
                            height: config.height,
                            format: PixelFormat::Rgba8Unorm,
                            color: ColorMetadata::srgb_premultiplied(),
                            sample_count: 1,
                            usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                            lifetime: ResourceLifetime::Transient,
                        });
                        next_res_id += 1;
                        let p_tint = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_tint,
                            label: "compute_shadow_tint".into(),
                            op: PassOp::Compute {
                                kernel: KERNEL_SHADOW_TINT.into(),
                                workgroups: wg,
                                params: shadow.color.to_vec(),
                            },
                            reads: vec![cur_res],
                            writes: vec![tint_res],
                            order_deps: vec![cur_dep],
                            required_capabilities: CapabilityFlags::COMPUTE_PASS,
                        });
                        let (shadow_res, shadow_dep) = if shadow.blur_radius > 0 {
                            let sh_h = graph.add_resource(ResourceDesc {
                                id: ResourceId(next_res_id),
                                label: "shadow_blur_h".into(),
                                width: config.width,
                                height: config.height,
                                format: PixelFormat::Rgba8Unorm,
                                color: ColorMetadata::srgb_premultiplied(),
                                sample_count: 1,
                                usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                lifetime: ResourceLifetime::Transient,
                            });
                            next_res_id += 1;
                            let sh_v = graph.add_resource(ResourceDesc {
                                id: ResourceId(next_res_id),
                                label: "shadow_blur_v".into(),
                                width: config.width,
                                height: config.height,
                                format: PixelFormat::Rgba8Unorm,
                                color: ColorMetadata::srgb_premultiplied(),
                                sample_count: 1,
                                usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                                lifetime: ResourceLifetime::Transient,
                            });
                            next_res_id += 1;
                            let p_h = PassId(next_pass_id);
                            next_pass_id += 1;
                            graph.add_pass(PassNode {
                                id: p_h,
                                label: "compute_shadow_blur_h".into(),
                                op: PassOp::Compute {
                                    kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                                    workgroups: wg,
                                    params: vec![shadow.blur_radius as f32],
                                },
                                reads: vec![tint_res],
                                writes: vec![sh_h],
                                order_deps: vec![p_tint],
                                required_capabilities: CapabilityFlags::COMPUTE_PASS,
                            });
                            let p_v = PassId(next_pass_id);
                            next_pass_id += 1;
                            graph.add_pass(PassNode {
                                id: p_v,
                                label: "compute_shadow_blur_v".into(),
                                op: PassOp::Compute {
                                    kernel: KERNEL_SEPARABLE_BOX_BLUR_V.into(),
                                    workgroups: wg,
                                    params: vec![shadow.blur_radius as f32],
                                },
                                reads: vec![sh_h],
                                writes: vec![sh_v],
                                order_deps: vec![p_h],
                                required_capabilities: CapabilityFlags::COMPUTE_PASS,
                            });
                            (sh_v, p_v)
                        } else {
                            (tint_res, p_tint)
                        };
                        let p_shadow_comp = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_shadow_comp,
                            label: "composite_layer_shadow".into(),
                            op: PassOp::Composite {
                                source: shadow_res,
                                opacity: parts.opacity,
                                blend_mode: parts.blend_mode,
                                region: Some(RectBounds {
                                    x: shadow.offset_x,
                                    y: shadow.offset_y,
                                    w: config.width as f32,
                                    h: config.height as f32,
                                }),
                            },
                            reads: vec![shadow_res, out],
                            writes: vec![out],
                            order_deps: last_out_writer
                                .into_iter()
                                .chain(Some(shadow_dep))
                                .collect(),
                            required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                        });
                        last_out_writer = Some(p_shadow_comp);
                    }

                    // 5. Composite final filtered/clipped/masked layer with opacity & blend mode.
                    let p_comp = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_comp,
                        label: "composite_offscreen_layer".into(),
                        op: PassOp::Composite {
                            source: cur_res,
                            opacity: parts.opacity,
                            blend_mode: parts.blend_mode,
                            region: None,
                        },
                        reads: vec![cur_res, out],
                        writes: vec![out],
                        order_deps: last_out_writer.into_iter().chain(Some(cur_dep)).collect(),
                        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                    });
                    last_out_writer = Some(p_comp);
                }
                PartitionItem::GpuTrackMatte(parts) => {
                    flush_gpu(
                        &mut graph,
                        &mut pending_gpu,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    ensure_output_initialized(
                        &mut graph,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_pass_id,
                    );
                    let target_res = graph.add_resource(color_output_desc(
                        ResourceId(next_res_id),
                        "track_matte_target",
                        config.width,
                        config.height,
                        msaa,
                        ResourceLifetime::Transient,
                        TextureUsage::SAMPLED,
                    ));
                    next_res_id += 1;
                    let p_target = emit_scene_into(
                        &mut graph,
                        std::slice::from_ref(parts.target),
                        &[],
                        target_res,
                        "track_matte_target_raster",
                        config.width,
                        config.height,
                        msaa,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    let matte_res = graph.add_resource(color_output_desc(
                        ResourceId(next_res_id),
                        "track_matte_src",
                        config.width,
                        config.height,
                        msaa,
                        ResourceLifetime::Transient,
                        TextureUsage::SAMPLED,
                    ));
                    next_res_id += 1;
                    let p_matte = emit_scene_into(
                        &mut graph,
                        std::slice::from_ref(parts.matte),
                        &[],
                        matte_res,
                        "track_matte_src_raster",
                        config.width,
                        config.height,
                        msaa,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    let masked_res = graph.add_resource(ResourceDesc {
                        id: ResourceId(next_res_id),
                        label: "track_matte_masked".into(),
                        width: config.width,
                        height: config.height,
                        format: PixelFormat::Rgba8Unorm,
                        color: ColorMetadata::srgb_premultiplied(),
                        sample_count: 1,
                        usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                        lifetime: ResourceLifetime::Transient,
                    });
                    next_res_id += 1;
                    let p_apply = PassId(next_pass_id);
                    next_pass_id += 1;
                    let wg = [config.width.div_ceil(8), config.height.div_ceil(8), 1];
                    graph.add_pass(PassNode {
                        id: p_apply,
                        label: "compute_track_matte".into(),
                        op: PassOp::Compute {
                            kernel: KERNEL_APPLY_MASK.into(),
                            workgroups: wg,
                            params: vec![parts.mode_code],
                        },
                        reads: vec![target_res, matte_res],
                        writes: vec![masked_res],
                        order_deps: vec![p_target, p_matte],
                        required_capabilities: CapabilityFlags::COMPUTE_PASS,
                    });
                    let p_comp = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_comp,
                        label: "composite_track_matte".into(),
                        op: PassOp::Composite {
                            source: masked_res,
                            opacity: 1.0,
                            blend_mode: BlendMode::Normal,
                            region: None,
                        },
                        reads: vec![masked_res, out],
                        writes: vec![out],
                        order_deps: last_out_writer.into_iter().chain(Some(p_apply)).collect(),
                        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                    });
                    last_out_writer = Some(p_comp);
                }
                PartitionItem::GpuInvertedVectorShape(parts) => {
                    flush_gpu(
                        &mut graph,
                        &mut pending_gpu,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    ensure_output_initialized(
                        &mut graph,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_pass_id,
                    );
                    let mut inner_path = parts.path.clone();
                    inner_path.inverted = false;
                    let wg = [config.width.div_ceil(8), config.height.div_ceil(8), 1];
                    if let Some(fill) = parts.fill {
                        let fill_res = graph.add_resource(color_output_desc(
                            ResourceId(next_res_id),
                            "inv_shape_fill",
                            config.width,
                            config.height,
                            msaa,
                            ResourceLifetime::Transient,
                            TextureUsage::SAMPLED,
                        ));
                        next_res_id += 1;
                        let p_fill = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_fill,
                            label: "inv_shape_fill_raster".into(),
                            op: PassOp::Raster2D {
                                scene: Scene {
                                    nodes: vec![SceneNode::Rect {
                                        x: 0.0,
                                        y: 0.0,
                                        w: config.width as f32,
                                        h: config.height as f32,
                                        fill,
                                        stroke: None,
                                        stroke_width: 0.0,
                                        corner_radius: 0.0,
                                    }],
                                },
                                clear: ClearOp::Clear(Color::TRANSPARENT),
                                path_mask: None,
                            },
                            reads: Vec::new(),
                            writes: vec![fill_res],
                            order_deps: Vec::new(),
                            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
                        });
                        let mask_node = SceneNode::VectorShape {
                            path: inner_path.clone(),
                            fill: Some(Color::WHITE),
                            stroke_color: None,
                            stroke_width: 0.0,
                            opacity: 1.0,
                        };
                        let mask_caps =
                            required_capabilities_for_nodes(std::slice::from_ref(&mask_node));
                        let mask_res = graph.add_resource(color_output_desc(
                            ResourceId(next_res_id),
                            "inv_shape_mask",
                            config.width,
                            config.height,
                            msaa,
                            ResourceLifetime::Transient,
                            TextureUsage::SAMPLED,
                        ));
                        next_res_id += 1;
                        let p_mask = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_mask,
                            label: "inv_shape_mask_raster".into(),
                            op: PassOp::Raster2D {
                                scene: Scene {
                                    nodes: vec![mask_node],
                                },
                                clear: ClearOp::Clear(Color::TRANSPARENT),
                                path_mask: None,
                            },
                            reads: Vec::new(),
                            writes: vec![mask_res],
                            order_deps: Vec::new(),
                            required_capabilities: mask_caps,
                        });
                        let masked_res = graph.add_resource(ResourceDesc {
                            id: ResourceId(next_res_id),
                            label: "inv_shape_masked".into(),
                            width: config.width,
                            height: config.height,
                            format: PixelFormat::Rgba8Unorm,
                            color: ColorMetadata::srgb_premultiplied(),
                            sample_count: 1,
                            usage: TextureUsage::STORAGE.union(TextureUsage::SAMPLED),
                            lifetime: ResourceLifetime::Transient,
                        });
                        next_res_id += 1;
                        let p_apply = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_apply,
                            label: "compute_inv_shape_mask".into(),
                            op: PassOp::Compute {
                                kernel: KERNEL_APPLY_MASK.into(),
                                workgroups: wg,
                                params: vec![MASK_MODE_ALPHA_INVERTED],
                            },
                            reads: vec![fill_res, mask_res],
                            writes: vec![masked_res],
                            order_deps: vec![p_fill, p_mask],
                            required_capabilities: CapabilityFlags::COMPUTE_PASS,
                        });
                        let p_comp = PassId(next_pass_id);
                        next_pass_id += 1;
                        graph.add_pass(PassNode {
                            id: p_comp,
                            label: "composite_inv_shape_fill".into(),
                            op: PassOp::Composite {
                                source: masked_res,
                                opacity: parts.opacity,
                                blend_mode: BlendMode::Normal,
                                region: None,
                            },
                            reads: vec![masked_res, out],
                            writes: vec![out],
                            order_deps: last_out_writer.into_iter().chain(Some(p_apply)).collect(),
                            required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                        });
                        last_out_writer = Some(p_comp);
                    }
                    if parts.stroke_color.is_some() && parts.stroke_width > 0.0 {
                        let stroke_node = SceneNode::VectorShape {
                            path: inner_path,
                            fill: None,
                            stroke_color: parts.stroke_color,
                            stroke_width: parts.stroke_width,
                            opacity: parts.opacity,
                        };
                        pending_gpu.push(stroke_node);
                    }
                }
                PartitionItem::GpuNoise(parts) => {
                    flush_gpu(
                        &mut graph,
                        &mut pending_gpu,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    ensure_output_initialized(
                        &mut graph,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_pass_id,
                    );
                    let noise_res = graph.add_resource(color_output_desc(
                        ResourceId(next_res_id),
                        "fractal_noise_surface",
                        (parts.bounds.w as u32).max(1),
                        (parts.bounds.h as u32).max(1),
                        1,
                        ResourceLifetime::Transient,
                        TextureUsage::SAMPLED.union(TextureUsage::STORAGE),
                    ));
                    next_res_id += 1;
                    let p_noise = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_noise,
                        label: "fractal_noise".into(),
                        op: PassOp::FractalNoise {
                            config: parts.config,
                            origin: parts.origin,
                            size: parts.size,
                            transform: None,
                        },
                        reads: Vec::new(),
                        writes: vec![noise_res],
                        order_deps: Vec::new(),
                        required_capabilities: CapabilityFlags::PROCEDURAL_NOISE,
                    });
                    let p_comp = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_comp,
                        label: "composite_fractal_noise".into(),
                        op: PassOp::Composite {
                            source: noise_res,
                            opacity: parts.opacity,
                            blend_mode: parts.blend_mode,
                            region: Some(parts.bounds),
                        },
                        reads: vec![noise_res, out],
                        writes: vec![out],
                        order_deps: last_out_writer.into_iter().chain(Some(p_noise)).collect(),
                        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                    });
                    last_out_writer = Some(p_comp);
                }
                PartitionItem::CpuIsland { node, bounds } => {
                    flush_gpu(
                        &mut graph,
                        &mut pending_gpu,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_res_id,
                        &mut next_pass_id,
                    );
                    ensure_output_initialized(
                        &mut graph,
                        &mut output_initialized,
                        &mut last_out_writer,
                        &mut next_pass_id,
                    );
                    let iw = (bounds.w as u32).max(1);
                    let ih = (bounds.h as u32).max(1);
                    let island_res = graph.add_resource(color_output_desc(
                        ResourceId(next_res_id),
                        "cpu_island_surface",
                        iw,
                        ih,
                        1,
                        ResourceLifetime::Transient,
                        TextureUsage::SAMPLED.union(TextureUsage::COPY_DST),
                    ));
                    next_res_id += 1;
                    let p_island = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_island,
                        label: "bounded_cpu_island".into(),
                        op: PassOp::CpuIsland {
                            scene: Scene {
                                nodes: vec![node.clone()],
                            },
                            bounds: Some(bounds),
                            reason: "bounded CPU island for GPU-unsupported node".into(),
                        },
                        reads: Vec::new(),
                        writes: vec![island_res],
                        order_deps: Vec::new(),
                        required_capabilities: CapabilityFlags::CPU_ISLAND,
                    });
                    let p_comp = PassId(next_pass_id);
                    next_pass_id += 1;
                    graph.add_pass(PassNode {
                        id: p_comp,
                        label: "composite_cpu_island".into(),
                        op: PassOp::Composite {
                            source: island_res,
                            opacity: 1.0,
                            blend_mode: BlendMode::Normal,
                            region: Some(bounds),
                        },
                        reads: vec![island_res, out],
                        writes: vec![out],
                        order_deps: last_out_writer.into_iter().chain(Some(p_island)).collect(),
                        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
                    });
                    last_out_writer = Some(p_comp);
                }
            }
        }
        flush_gpu(
            &mut graph,
            &mut pending_gpu,
            &mut output_initialized,
            &mut last_out_writer,
            &mut next_res_id,
            &mut next_pass_id,
        );
        // Only noise drawing nothing: the frame is still cleared.
        ensure_output_initialized(
            &mut graph,
            &mut output_initialized,
            &mut last_out_writer,
            &mut next_pass_id,
        );
        return graph;
    }

    // Default single-pass scene rasterization (or CPU island if required capabilities
    // exceed non-CPU capabilities and CPU_ISLAND is available).
    let out = graph.add_resource(color_output_desc(
        ResourceId(0),
        "frame_output",
        config.width,
        config.height,
        msaa,
        ResourceLifetime::Output,
        TextureUsage::CPU_READBACK,
    ));
    graph.set_output(out);
    let scene_caps = required_capabilities_for_nodes(&scene.nodes);
    let missing = scene_caps.missing(opts.capabilities);
    if !missing.is_empty() && opts.capabilities.contains(CapabilityFlags::CPU_ISLAND) {
        graph.add_pass(PassNode {
            id: PassId(0),
            label: "cpu_fallback_scene".into(),
            op: PassOp::CpuIsland {
                scene: scene.clone(),
                bounds: None,
                reason: "scene contains GPU-unsupported nodes or effects".into(),
            },
            reads: Vec::new(),
            writes: vec![out],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::CPU_ISLAND,
        });
    } else {
        graph.add_pass(PassNode {
            id: PassId(0),
            label: "main_scene".into(),
            op: PassOp::Raster2D {
                scene: scene.clone(),
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: Vec::new(),
            writes: vec![out],
            order_deps: Vec::new(),
            required_capabilities: scene_caps,
        });
    }

    graph
}

/// Lower a [`Scene`] and validate/schedule it into an [`ExecutionPlan`].
/// Returns `true` when a [`rust_motion_doc::Path`] can be tessellated directly
/// into a single GPU triangle mesh without boolean ops or inversion.
///
/// For `FillRule::NonZero`, multiple `Combine`/`Join` components union
/// identically to one `NonZero` fill. For `FillRule::EvenOdd`, only a single
/// component (subpaths linked by `PathOp::Join`) matches `rust_motion_vector`
/// under a single tessellation; multi-component `EvenOdd` paths use the exact
/// cached RGBA patch path instead.
pub(crate) fn doc_path_is_gpu_compatible(path: &rust_motion_doc::Path) -> bool {
    !path.inverted
        && !path.subpaths.is_empty()
        && path.subpaths.iter().all(|sp| {
            matches!(
                sp.op,
                rust_motion_doc::PathOp::Combine | rust_motion_doc::PathOp::Join
            )
        })
        && (path.fill_rule == rust_motion_doc::FillRule::NonZero
            || path.subpaths[1..]
                .iter()
                .all(|sp| sp.op == rust_motion_doc::PathOp::Join))
        && !doc_path_components_may_overlap(path)
}

/// Whether two shape components (a `Combine` subpath with its `Join` subpaths)
/// have touching bounds. The CPU renderer unions components, while one
/// tessellated mesh applies the fill rule across them (opposite windings cut a
/// hole) and strokes their inner edges.
fn doc_path_components_may_overlap(path: &rust_motion_doc::Path) -> bool {
    let mut components: Vec<(f64, f64, f64, f64)> = Vec::new();
    for subpath in &path.subpaths {
        let Some(b) = rust_motion_doc::Path::new(vec![subpath.clone()]).control_bounds() else {
            continue;
        };
        match components.last_mut() {
            Some(last) if subpath.op == rust_motion_doc::PathOp::Join => {
                *last = (
                    last.0.min(b.0),
                    last.1.min(b.1),
                    last.2.max(b.2),
                    last.3.max(b.3),
                );
            }
            _ => components.push(b),
        }
    }
    components.iter().enumerate().any(|(i, a)| {
        components[i + 1..]
            .iter()
            .any(|b| a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3)
    })
}

/// Returns `true` when a [`rust_motion_doc::Path`] can be rendered on the GPU
/// via a tight cached RGBA patch (non-inverted paths with boolean ops such as
/// `Subtract`, `Intersect`, or `Exclude`).
pub(crate) fn doc_path_is_gpu_patch_compatible(path: &rust_motion_doc::Path) -> bool {
    !path.inverted && !path.subpaths.is_empty()
}

/// Convert a GPU-compatible [`rust_motion_doc::Path`] into a [`tiny_skia::Path`].
pub(crate) fn doc_path_to_tiny_skia(path: &rust_motion_doc::Path) -> Option<tiny_skia::Path> {
    if !doc_path_is_gpu_compatible(path) {
        return None;
    }
    let mut pb = tiny_skia::PathBuilder::new();
    let mut any = false;
    for sp in &path.subpaths {
        let segs = sp.segments();
        if segs.is_empty() {
            continue;
        }
        any = true;
        let first = segs[0][0];
        pb.move_to(first.x as f32, first.y as f32);
        for [_, c1, c2, p1] in segs {
            pb.cubic_to(
                c1.x as f32,
                c1.y as f32,
                c2.x as f32,
                c2.y as f32,
                p1.x as f32,
                p1.y as f32,
            );
        }
        if sp.closed {
            pb.close();
        }
    }
    if !any {
        return None;
    }
    pb.finish()
}

pub(crate) fn lower_scene_to_plan(
    scene: &Scene,
    config: &FrameConfig,
    opts: &LowerOptions,
) -> Result<ExecutionPlan, GraphValidationError> {
    let graph = lower_scene_to_graph(scene, config, opts);
    ExecutionPlan::compile(graph)
}

#[cfg(test)]
mod transform_tests {
    use super::*;
    use crate::scene::{ImageFit, Transform2D};

    fn image(w: f32, h: f32) -> SceneNode {
        SceneNode::Image {
            src: String::new(),
            x: 0.0,
            y: 0.0,
            w,
            h,
            opacity: 1.0,
            fit: ImageFit::Fill,
        }
    }

    fn group(transform: Transform2D, child: SceneNode) -> SceneNode {
        SceneNode::Group {
            transform,
            opacity: 1.0,
            children: vec![child],
        }
    }

    #[test]
    fn overlap_check_places_nested_groups_like_the_renderer() {
        // The nested image covers (20..40, 0..20): right of a 15 pixel wide image, on top of a
        // 25 pixel wide one.
        let nested = || {
            group(
                Transform2D::scale_uniform(2.0),
                group(Transform2D::translate(10.0, 0.0), image(10.0, 10.0)),
            )
        };
        let supported = |width| {
            gpu_normal_texture_layer_supported(
                &[image(width, 20.0), nested()],
                Transform::identity(),
            )
        };
        assert!(supported(15.0));
        assert!(!supported(25.0));
    }

    #[test]
    fn island_bounds_place_nested_groups_like_the_renderer() {
        // The nested image covers (40..80, 20..60).
        let layer = SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: Default::default(),
            filters: Vec::new(),
            shadow: None,
            children: vec![group(
                Transform2D::translate(20.0, 20.0).with_scale_uniform(2.0),
                group(Transform2D::translate(10.0, 0.0), image(20.0, 20.0)),
            )],
        };
        let bounds = isolatable_cpu_node_bounds(&layer, 128, 128).unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.w, bounds.h),
            (40.0, 20.0, 40.0, 40.0)
        );
    }
}
