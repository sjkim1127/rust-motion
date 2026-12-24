//! Backend-independent internal Render IR types.
//!
//! This module defines logical resources, formats, color metadata, pass
//! operations, and capability flags without depending on any graphics backend
//! (`wgpu`, Metal, Vulkan) or leaking into the public 1.x `Scene` API.

use crate::scene::{BlendMode, Color, Scene, Transform2D};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Built-in compute kernel identifier for horizontal separable box blur.
pub(crate) const KERNEL_SEPARABLE_BOX_BLUR_H: &str = "separable_box_blur_h";
/// Built-in compute kernel identifier for vertical separable box blur.
pub(crate) const KERNEL_SEPARABLE_BOX_BLUR_V: &str = "separable_box_blur_v";
/// Built-in compute kernel identifier for 3x4 premultiplied RGBA color matrix.
pub(crate) const KERNEL_COLOR_MATRIX: &str = "color_matrix";
/// Built-in compute kernel identifier for 3D LUT color transform.
pub(crate) const KERNEL_LUT_3D: &str = "lut_3d";
pub(crate) const KERNEL_CHANNEL_TABLE: &str = "channel_table";
pub(crate) const KERNEL_POINT_COLOR: &str = "point_color";
pub(crate) const KERNEL_PHOTO_FILTER: &str = "photo_filter";
/// Built-in compute kernel identifier for 2D image resampling (bilinear or Catmull-Rom bicubic).
pub(crate) const KERNEL_RESAMPLE: &str = "resample";
/// Built-in compute kernel identifier for applying an alpha/luminance mask surface to a color layer.
pub(crate) const KERNEL_APPLY_MASK: &str = "apply_mask";
/// Built-in compute kernel identifier for tinting a layer's alpha into a premultiplied drop-shadow buffer.
pub(crate) const KERNEL_SHADOW_TINT: &str = "shadow_tint";
/// Built-in compute kernel identifier for directional RGB chromatic aberration.
pub(crate) const KERNEL_CHROMATIC_ABERRATION: &str = "chromatic_aberration";
/// Built-in compute kernel identifier for distortion remaps (`Twirl`, `Pinch`, `Spherize`, `Ripple`).
pub(crate) const KERNEL_DISTORT: &str = "distort";
/// Built-in compute kernel identifier for 1D separable Gaussian blur (used by sharpen/high-pass chains).
pub(crate) const KERNEL_GAUSSIAN_BLUR: &str = "gaussian_blur";
/// Built-in compute kernel identifier for combining original and Gaussian-blurred textures
/// (`UnsharpMask`, `HighPass`, `SmartSharpen`).
pub(crate) const KERNEL_SHARPEN_COMBINE: &str = "sharpen_combine";
/// Built-in compute kernel identifier for bilateral surface blur.
pub(crate) const KERNEL_SURFACE_BLUR: &str = "surface_blur";
/// Built-in compute kernel identifier for spin/zoom radial blur.
pub(crate) const KERNEL_RADIAL_BLUR: &str = "radial_blur";
/// Built-in compute kernel identifier for directional/camera motion blur.
pub(crate) const KERNEL_MOTION_BLUR: &str = "motion_blur";
/// Built-in compute kernel identifier for Brown-Conrady lens distortion & vignetting.
pub(crate) const KERNEL_LENS_CORRECTION: &str = "lens_correction";
/// Built-in compute kernel identifier for RGBA displacement map warping.
pub(crate) const KERNEL_DISPLACEMENT_MAP: &str = "displacement_map";
/// Built-in compute kernel identifier for extracting optical glow highlights.
pub(crate) const KERNEL_OPTICAL_GLOW_EXTRACT: &str = "optical_glow_extract";
/// Built-in compute kernel identifier for accumulating scaled optical glow octaves.
pub(crate) const KERNEL_OPTICAL_GLOW_ACC: &str = "optical_glow_acc";
/// Built-in compute kernel identifier for tinting and blending optical glow onto the source.
pub(crate) const KERNEL_OPTICAL_GLOW_BLEND: &str = "optical_glow_blend";
/// Built-in compute kernel identifier for procedural analog film grain.
pub(crate) const KERNEL_FILM_GRAIN: &str = "film_grain";
/// Built-in compute kernel identifier for extracting film halation highlights.
pub(crate) const KERNEL_HALATION_EXTRACT: &str = "halation_extract";
/// Built-in compute kernel identifier for edge-truncated separable box blur (film halation).
pub(crate) const KERNEL_HALATION_BLUR: &str = "halation_blur";
/// Built-in compute kernel identifier for blending film halation glow onto the source.
pub(crate) const KERNEL_HALATION_BLEND: &str = "halation_blend";

/// Header length in `f32` elements for [`KERNEL_DISPLACEMENT_MAP`] parameters.
pub(crate) const DISPLACEMENT_HEADER_LEN: usize = 8;

/// Mode selectors passed as `params[0]` for [`KERNEL_DISTORT`].
pub(crate) const DISTORT_MODE_TWIRL: f32 = 0.0;
pub(crate) const DISTORT_MODE_PINCH: f32 = 1.0;
pub(crate) const DISTORT_MODE_SPHERIZE: f32 = 2.0;
pub(crate) const DISTORT_MODE_RIPPLE: f32 = 3.0;

/// Mode selectors passed as `params[0]` for [`KERNEL_SHARPEN_COMBINE`].
pub(crate) const SHARPEN_MODE_UNSHARP: f32 = 0.0;
pub(crate) const SHARPEN_MODE_HIGH_PASS: f32 = 1.0;
pub(crate) const SHARPEN_MODE_SMART: f32 = 2.0;

/// Mask mode selector passed as `params[0]` for [`KERNEL_APPLY_MASK`].
pub(crate) const MASK_MODE_ALPHA: f32 = 0.0;
pub(crate) const MASK_MODE_ALPHA_INVERTED: f32 = 1.0;
pub(crate) const MASK_MODE_LUMINANCE: f32 = 2.0;
pub(crate) const MASK_MODE_LUMINANCE_INVERTED: f32 = 3.0;

/// Resample filter selector passed as `params[0]` for [`KERNEL_RESAMPLE`].
pub(crate) const RESAMPLE_MODE_BILINEAR: f32 = 0.0;
pub(crate) const RESAMPLE_MODE_BICUBIC: f32 = 1.0;

/// Header length in `f32` elements for [`KERNEL_LUT_3D`] parameters.
pub(crate) const LUT3D_HEADER_LEN: usize = 9;
/// Maximum LUT edge dimension accepted for GPU compute lowering (65^3 * 16 B ~= 4.4 MiB).
pub(crate) const MAX_GPU_LUT_SIZE: usize = 65;

/// Validated parameter payload for [`KERNEL_LUT_3D`].
#[derive(Debug, Clone)]
pub(crate) struct Lut3dKernelParams {
    pub(crate) size: usize,
    pub(crate) amount: f32,
    pub(crate) tetrahedral: bool,
    pub(crate) domain_min: [f32; 3],
    pub(crate) domain_max: [f32; 3],
    /// Flattened RGB triplets (`size * size * size * 3`), ordered red fastest, then green, then blue.
    pub(crate) data: Vec<[f32; 3]>,
}

/// Encode a [`crate::lut3d::Lut3d`] and blend parameters into a flat `f32` vector for [`PassOp::Compute`].
pub(crate) fn encode_lut3d_params(
    lut: &crate::lut3d::Lut3d,
    amount: f32,
    tetrahedral: bool,
) -> Vec<f32> {
    let mut params = Vec::with_capacity(LUT3D_HEADER_LEN + lut.data.len() * 3);
    params.push(lut.size as f32);
    params.push(amount.clamp(0.0, 1.0));
    params.push(if tetrahedral { 1.0 } else { 0.0 });
    params.extend_from_slice(&lut.domain_min);
    params.extend_from_slice(&lut.domain_max);
    for entry in &lut.data {
        params.extend_from_slice(entry);
    }
    params
}

/// Decode and validate [`KERNEL_LUT_3D`] compute parameters.
pub(crate) fn decode_lut3d_params(params: &[f32]) -> Result<Lut3dKernelParams, String> {
    if params.len() < LUT3D_HEADER_LEN {
        return Err(format!(
            "lut_3d requires at least {LUT3D_HEADER_LEN} header floats, got {}",
            params.len()
        ));
    }
    let size_f = params[0];
    if !size_f.is_finite() || size_f.fract() != 0.0 || size_f < 2.0 || size_f > 256.0 {
        return Err(format!(
            "invalid lut_3d size {size_f} (expected integer 2..=256)"
        ));
    }
    let size = size_f as usize;
    let amount = params[1];
    if !amount.is_finite() {
        return Err("lut_3d amount must be finite".into());
    }
    let tetrahedral = params[2] >= 0.5;
    let domain_min = [params[3], params[4], params[5]];
    let domain_max = [params[6], params[7], params[8]];
    if domain_min.iter().chain(&domain_max).any(|v| !v.is_finite()) {
        return Err("lut_3d domain bounds must be finite".into());
    }
    let entries = size
        .checked_mul(size)
        .and_then(|n| n.checked_mul(size))
        .ok_or_else(|| "lut_3d size overflows".to_string())?;
    let expected_len = entries
        .checked_mul(3)
        .and_then(|n| n.checked_add(LUT3D_HEADER_LEN))
        .ok_or_else(|| "lut_3d parameter length overflows".to_string())?;
    if params.len() != expected_len {
        return Err(format!(
            "lut_3d size {size} expects {expected_len} floats, got {}",
            params.len()
        ));
    }
    let mut data = Vec::with_capacity(entries);
    for chunk in params[LUT3D_HEADER_LEN..].chunks_exact(3) {
        data.push([chunk[0], chunk[1], chunk[2]]);
    }
    Ok(Lut3dKernelParams {
        size,
        amount: amount.clamp(0.0, 1.0),
        tetrahedral,
        domain_min,
        domain_max,
        data,
    })
}

/// Typed handle to a logical surface/buffer resource within a [`RenderGraph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct ResourceId(pub(crate) u32);

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "R{}", self.0)
    }
}

/// Typed handle to a pass node within a [`RenderGraph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct PassId(pub(crate) u32);

impl fmt::Display for PassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P{}", self.0)
    }
}

/// Pixel storage format for a logical render resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum PixelFormat {
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Rgba16Float,
    R8Unorm,
}

impl PixelFormat {
    pub(crate) const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb => 4,
            Self::Rgba16Float => 8,
            Self::R8Unorm => 1,
        }
    }

    pub(crate) const fn is_color(self) -> bool {
        matches!(
            self,
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb | Self::Rgba16Float
        )
    }

    pub(crate) const fn is_mask(self) -> bool {
        matches!(self, Self::R8Unorm)
    }
}

/// Color space semantics carried by a render resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum ColorSpace {
    Srgb,
    LinearSrgb,
    DisplayP3,
    Rec2020Pq,
}

/// Alpha representation carried by a render resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum AlphaMode {
    Straight,
    Premultiplied,
    Opaque,
}

/// Combined color and alpha metadata for a logical resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct ColorMetadata {
    pub(crate) space: ColorSpace,
    pub(crate) alpha: AlphaMode,
}

impl ColorMetadata {
    pub(crate) const fn srgb_premultiplied() -> Self {
        Self {
            space: ColorSpace::Srgb,
            alpha: AlphaMode::Premultiplied,
        }
    }

    pub(crate) const fn mask_linear() -> Self {
        Self {
            space: ColorSpace::LinearSrgb,
            alpha: AlphaMode::Straight,
        }
    }
}

/// Bitflag set describing how a resource is used across passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct TextureUsage(u8);

impl TextureUsage {
    pub(crate) const EMPTY: Self = Self(0);
    pub(crate) const RENDER_TARGET: Self = Self(1 << 0);
    pub(crate) const SAMPLED: Self = Self(1 << 1);
    pub(crate) const STORAGE: Self = Self(1 << 2);
    pub(crate) const COPY_SRC: Self = Self(1 << 3);
    pub(crate) const COPY_DST: Self = Self(1 << 4);
    pub(crate) const CPU_READBACK: Self = Self(1 << 5);

    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub(crate) fn names(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.contains(Self::RENDER_TARGET) {
            out.push("render_target");
        }
        if self.contains(Self::SAMPLED) {
            out.push("sampled");
        }
        if self.contains(Self::STORAGE) {
            out.push("storage");
        }
        if self.contains(Self::COPY_SRC) {
            out.push("copy_src");
        }
        if self.contains(Self::COPY_DST) {
            out.push("copy_dst");
        }
        if self.contains(Self::CPU_READBACK) {
            out.push("cpu_readback");
        }
        if out.is_empty() {
            out.push("none");
        }
        out
    }
}

/// Ownership and lifetime class of a logical resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum ResourceLifetime {
    /// Pre-populated input supplied outside the graph (e.g. imported texture).
    External,
    /// Intermediate graph resource eligible for pool reuse after its last read.
    Transient,
    /// Final frame output surface produced by the graph.
    Output,
}

/// Logical resource description in the Render IR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResourceDesc {
    pub(crate) id: ResourceId,
    pub(crate) label: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: PixelFormat,
    pub(crate) color: ColorMetadata,
    pub(crate) sample_count: u32,
    pub(crate) usage: TextureUsage,
    pub(crate) lifetime: ResourceLifetime,
}

impl ResourceDesc {
    /// Checked memory footprint in bytes (`width * height * bpp * sample_count`).
    pub(crate) fn checked_byte_size(&self) -> Option<u64> {
        u64::from(self.width)
            .checked_mul(u64::from(self.height))?
            .checked_mul(u64::from(self.format.bytes_per_pixel()))?
            .checked_mul(u64::from(self.sample_count))
    }
}

/// Target initialization behavior at the start of a raster/shader pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ClearOp {
    Load,
    Clear(Color),
    DontCare,
}

/// Rectangular region in canvas pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct RectBounds {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
}

impl RectBounds {
    pub(crate) fn is_valid(&self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            && self.w > 0.0
            && self.h > 0.0
    }
}

/// Backend-independent capability requirements for pass lowering and validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub(crate) struct CapabilityFlags(u32);

impl CapabilityFlags {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const RASTER_2D_ANALYTIC: Self = Self(1 << 0);
    pub(crate) const RASTER_2D_MESH: Self = Self(1 << 1);
    pub(crate) const RASTER_2D_IMAGE: Self = Self(1 << 2);
    pub(crate) const RASTER_2D_TEXT: Self = Self(1 << 3);
    pub(crate) const BLEND_BASIC: Self = Self(1 << 4);
    pub(crate) const BLEND_EXTENDED: Self = Self(1 << 5);
    pub(crate) const OFFSCREEN_COMPOSITE: Self = Self(1 << 6);
    pub(crate) const PATH_MASK: Self = Self(1 << 7);
    pub(crate) const SHADER_PASS: Self = Self(1 << 8);
    pub(crate) const COMPUTE_PASS: Self = Self(1 << 9);
    pub(crate) const COPY_OP: Self = Self(1 << 10);
    pub(crate) const CPU_ISLAND: Self = Self(1 << 11);
    pub(crate) const TIMESTAMP_QUERY: Self = Self(1 << 12);
    pub(crate) const RASTER_EXTENDED: Self = Self(1 << 13);
    /// Generates [`PassOp::FractalNoise`] itself, so noise nodes need no CPU island.
    pub(crate) const PROCEDURAL_NOISE: Self = Self(1 << 14);
    /// Implements every built-in compute kernel. [`Self::COMPUTE_PASS`] alone only
    /// promises the box blur, colour matrix and 3D LUT kernels, so lowering keeps
    /// effects that need any other kernel, or repeated box blur edges, on the CPU.
    pub(crate) const EXTENDED_KERNELS: Self = Self(1 << 15);
    /// Implements the channel-table and point-colour kernels, so colour filters
    /// run on a composited layer instead of on the CPU.
    pub(crate) const COLOR_KERNELS: Self = Self(1 << 16);

    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) const fn missing(self, available: Self) -> Self {
        Self(self.0 & !available.0)
    }

    pub(crate) fn names(self) -> Vec<&'static str> {
        const ALL: &[(CapabilityFlags, &str)] = &[
            (CapabilityFlags::RASTER_2D_ANALYTIC, "raster_2d_analytic"),
            (CapabilityFlags::RASTER_2D_MESH, "raster_2d_mesh"),
            (CapabilityFlags::RASTER_2D_IMAGE, "raster_2d_image"),
            (CapabilityFlags::RASTER_2D_TEXT, "raster_2d_text"),
            (CapabilityFlags::BLEND_BASIC, "blend_basic"),
            (CapabilityFlags::BLEND_EXTENDED, "blend_extended"),
            (CapabilityFlags::OFFSCREEN_COMPOSITE, "offscreen_composite"),
            (CapabilityFlags::PATH_MASK, "path_mask"),
            (CapabilityFlags::SHADER_PASS, "shader_pass"),
            (CapabilityFlags::EXTENDED_KERNELS, "extended_kernels"),
            (CapabilityFlags::COLOR_KERNELS, "color_kernels"),
            (CapabilityFlags::COMPUTE_PASS, "compute_pass"),
            (CapabilityFlags::COPY_OP, "copy_op"),
            (CapabilityFlags::CPU_ISLAND, "cpu_island"),
            (CapabilityFlags::TIMESTAMP_QUERY, "timestamp_query"),
            (CapabilityFlags::RASTER_EXTENDED, "raster_extended"),
            (CapabilityFlags::PROCEDURAL_NOISE, "procedural_noise"),
        ];
        ALL.iter()
            .filter_map(|(flag, name)| self.contains(*flag).then_some(*name))
            .collect()
    }
}

/// Operation performed by a single render pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum PassOp {
    /// Rasterize a scene fragment into a color target, optionally clipped by an R8 path mask.
    Raster2D {
        scene: Scene,
        clear: ClearOp,
        path_mask: Option<ResourceId>,
    },
    /// Rasterize an SVG path into an `R8Unorm` mask surface.
    PathMask {
        path_d: String,
        transform: Transform2D,
    },
    /// Composite a resolved source surface onto a target surface.
    Composite {
        source: ResourceId,
        opacity: f32,
        blend_mode: BlendMode,
        region: Option<RectBounds>,
    },
    /// Dispatch a compute kernel over logical resources.
    Compute {
        kernel: String,
        workgroups: [u32; 3],
        params: Vec<f32>,
    },
    /// Copy pixel contents from a source surface into a destination surface.
    Copy {
        source: ResourceId,
        dst_origin: [u32; 2],
    },
    /// Execute a custom WGSL/procedural shader region onto a color target.
    Shader {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        source: String,
        time: f32,
        params: [f32; 4],
        opacity: f32,
        clear: ClearOp,
    },
    /// Generate fractal noise into a color target. Target pixel `p` takes pixel
    /// `p + origin` of the `size` image [`crate::vfx::generate_fractal_noise_pixmap`]
    /// makes from `config`; pixels outside that image are transparent. When `transform`
    /// is `Some([sx, ky, kx, sy, tx, ty])`, the generated `size` image is placed using
    /// that forward 2D affine transform (matching `tiny_skia::Transform::from_row` with
    /// nearest-neighbor sampling).
    FractalNoise {
        config: crate::vfx::FractalNoise,
        origin: [i32; 2],
        size: [u32; 2],
        #[serde(default)]
        transform: Option<[f32; 6]>,
    },
    /// Bounded CPU reference island for operations unsupported on the active GPU executor.
    CpuIsland {
        scene: Scene,
        bounds: Option<RectBounds>,
        reason: String,
    },
}

impl PassOp {
    pub(crate) const fn kind_name(&self) -> &'static str {
        match self {
            Self::Raster2D { .. } => "raster_2d",
            Self::PathMask { .. } => "path_mask",
            Self::Composite { .. } => "composite",
            Self::Compute { .. } => "compute",
            Self::Copy { .. } => "copy",
            Self::Shader { .. } => "shader",
            Self::FractalNoise { .. } => "fractal_noise",
            Self::CpuIsland { .. } => "cpu_island",
        }
    }
}

/// A pass node in a [`RenderGraph`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PassNode {
    pub(crate) id: PassId,
    pub(crate) label: String,
    pub(crate) op: PassOp,
    pub(crate) reads: Vec<ResourceId>,
    pub(crate) writes: Vec<ResourceId>,
    pub(crate) order_deps: Vec<PassId>,
    pub(crate) required_capabilities: CapabilityFlags,
}

/// Declarative, backend-independent render graph for a single frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RenderGraph {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) resources: Vec<ResourceDesc>,
    pub(crate) passes: Vec<PassNode>,
    pub(crate) output: Option<ResourceId>,
}

impl RenderGraph {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            resources: Vec::new(),
            passes: Vec::new(),
            output: None,
        }
    }

    pub(crate) fn add_resource(&mut self, desc: ResourceDesc) -> ResourceId {
        let id = desc.id;
        self.resources.push(desc);
        id
    }

    pub(crate) fn add_pass(&mut self, pass: PassNode) -> PassId {
        let id = pass.id;
        self.passes.push(pass);
        id
    }

    pub(crate) fn set_output(&mut self, id: ResourceId) {
        self.output = Some(id);
    }

    pub(crate) fn resource(&self, id: ResourceId) -> Option<&ResourceDesc> {
        self.resources.iter().find(|r| r.id == id)
    }

    pub(crate) fn pass(&self, id: PassId) -> Option<&PassNode> {
        self.passes.iter().find(|p| p.id == id)
    }
}
