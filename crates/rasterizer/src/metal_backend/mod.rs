//! Native Apple Silicon Metal [`RenderExecutor`] and zero-copy `IOSurface` VideoToolbox bridge.
//!
//! Uses unified memory (`MTLStorageMode::Shared`) for intermediate surfaces and
//! `CVMetalTextureCache` to bind `IOSurface`-backed `CVPixelBuffer` targets directly
//! into Metal compute shaders without CPU readback or swizzling copies.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

mod raster2d;
mod scene3d;

use image::RgbaImage;
use metal::foreign_types::{ForeignType, ForeignTypeRef};
use metal::{
    CommandBuffer, CommandQueue, CompileOptions, ComputePipelineState, Device,
    MTLCommandBufferStatus, MTLOrigin, MTLPixelFormat, MTLRegion, MTLResourceOptions, MTLSize,
    MTLStorageMode, MTLTextureType, MTLTextureUsage, Texture, TextureDescriptor, TextureRef,
};
use rust_motion_media_hwaccel::{HardwarePixelBuffer, HardwarePixelFormat, MetalTextureCache};

use crate::backend::{
    BackendCapabilities, BackendRenderStats, FrameConfig, FrameSink, RasterError, RasterizerBackend,
};
use crate::render_ir::{
    decode_lut3d_params, lower_scene_to_plan, CapabilityFlags, ClearOp, ExecutionError,
    ExecutionPlan, ExecutionReport, ExecutorCapabilities, LowerOptions, PassId, PassOp,
    PixelFormat, RenderExecutor, ResourceId, KERNEL_COLOR_MATRIX, KERNEL_LUT_3D,
    KERNEL_SEPARABLE_BOX_BLUR_H, KERNEL_SEPARABLE_BOX_BLUR_V,
};
use crate::scene::{BlendMode, Scene, SceneNode, Transform2D};
use crate::tiny_skia_backend::color_blend::composite_custom_psd_blend;
use crate::tiny_skia_backend::{svgpath_to_tiny_skia, TinySkiaBackend};
use scene3d::MAX_DIMENSION;
use tiny_skia::{FillRule, Paint, Pixmap, Transform};

/// Commit `cmd` and wait for it. The GPU can give up on a command buffer, for example when a
/// pass overflows the tiler's parameter buffer, and leave its targets half drawn. That must
/// fail the frame instead of returning those pixels.
fn commit_and_wait(cmd: &metal::CommandBufferRef, pass: PassId) -> Result<(), ExecutionError> {
    cmd.commit();
    cmd.wait_until_completed();
    match cmd.status() {
        MTLCommandBufferStatus::Completed => Ok(()),
        status => Err(ExecutionError::SubmissionFailed {
            pass,
            reason: format!("the GPU did not complete the work queued up to here ({status:?})"),
        }),
    }
}

/// [`commit_and_wait`] for the work still queued, if any.
fn wait_for_pending(pending: Option<CommandBuffer>, pass: PassId) -> Result<(), ExecutionError> {
    match pending {
        Some(cmd) => commit_and_wait(&cmd, pass),
        None => Ok(()),
    }
}

/// The pass that errors in the work after the pass loop are reported against.
fn last_pass(plan: &ExecutionPlan) -> PassId {
    plan.pass_order.last().copied().unwrap_or(PassId(0))
}

const METAL_COMPUTE_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct BlurParams {
    uint width;
    uint height;
    uint radius;
    uint axis;
};

struct ColorMatrixParams {
    uint width;
    uint height;
    uint _pad0;
    uint _pad1;
    float4 row0;
    float4 row1;
    float4 row2;
};

struct Lut3dParams {
    uint width;
    uint height;
    uint lut_size;
    uint tetrahedral;
    float4 domain_min;
    float4 domain_max;
    float amount;
    float _pad0;
    float _pad1;
    float _pad2;
};

struct CompositeParams {
    uint dst_width;
    uint dst_height;
    uint src_width;
    uint src_height;
    int dst_x;
    int dst_y;
    float opacity;
    uint _pad;
};

struct SurfaceOutParams {
    uint width;
    uint height;
};

struct YuvOutParams {
    uint width;
    uint height;
    uint full_range;
    uint _pad;
};

kernel void cs_box_blur(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_tex [[texture(1)]],
    constant BlurParams& p [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    bool horizontal = (p.axis == 0u);
    int axis_len = horizontal ? int(p.width) : int(p.height);
    uint lines = horizontal ? p.height : p.width;
    uint segment = horizontal ? gid.x : gid.y;
    uint line = horizontal ? gid.y : gid.x;
    int start = int(segment) * 64;
    if (line >= lines || start >= axis_len) {
        return;
    }
    int row = int(line);
    int end = min(start + 64, axis_len);
    int r = int(p.radius);
    uint4 kernel_size = uint4(2u * p.radius + 1u);
    uint4 acc = uint4(0u);
    for (int i = start - r; i <= start + r; i++) {
        if (i >= 0 && i < axis_len) {
            uint2 coord = horizontal ? uint2(uint(i), uint(row)) : uint2(uint(row), uint(i));
            float4 px = clamp(src_tex.read(coord), 0.0, 1.0);
            acc += uint4(round(px * 255.0));
        }
    }
    for (int i = start; i < end; i++) {
        uint2 coord = horizontal ? uint2(uint(i), uint(row)) : uint2(uint(row), uint(i));
        dst_tex.write(float4(acc / kernel_size) / 255.0, coord);
        int add_idx = i + r + 1;
        if (add_idx >= 0 && add_idx < axis_len) {
            uint2 add_coord = horizontal ? uint2(uint(add_idx), uint(row)) : uint2(uint(row), uint(add_idx));
            float4 px = clamp(src_tex.read(add_coord), 0.0, 1.0);
            acc += uint4(round(px * 255.0));
        }
        int sub_idx = i - r;
        if (sub_idx >= 0 && sub_idx < axis_len) {
            uint2 sub_coord = horizontal ? uint2(uint(sub_idx), uint(row)) : uint2(uint(row), uint(sub_idx));
            float4 px = clamp(src_tex.read(sub_coord), 0.0, 1.0);
            acc -= uint4(round(px * 255.0));
        }
    }
}

kernel void cs_color_matrix(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_tex [[texture(1)]],
    constant ColorMatrixParams& cm [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= cm.width || gid.y >= cm.height) {
        return;
    }
    float4 px = src_tex.read(gid);
    float3 rgb255 = px.rgb * 255.0;
    float a255 = px.a * 255.0;
    float r = clamp(round(dot(cm.row0.xyz, rgb255) + cm.row0.w * a255), 0.0, a255) / 255.0;
    float g = clamp(round(dot(cm.row1.xyz, rgb255) + cm.row1.w * a255), 0.0, a255) / 255.0;
    float b = clamp(round(dot(cm.row2.xyz, rgb255) + cm.row2.w * a255), 0.0, a255) / 255.0;
    dst_tex.write(float4(r, g, b, px.a), gid);
}

static inline float3 lut_at(const device float4* lut_table, uint r, uint g, uint b, uint n) {
    return lut_table[r + n * (g + n * b)].xyz;
}

kernel void cs_lut_3d(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_tex [[texture(1)]],
    constant Lut3dParams& lp [[buffer(0)]],
    const device float4* lut_table [[buffer(1)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= lp.width || gid.y >= lp.height) {
        return;
    }
    float4 px = src_tex.read(gid);
    float a = floor(clamp(px.a, 0.0, 1.0) * 255.0 + 0.5);
    if (a <= 0.0 || lp.amount <= 0.0) {
        dst_tex.write(px, gid);
        return;
    }
    float inv_a = 1.0 / a;
    float3 src_rgb = clamp(px.rgb * (255.0 * inv_a), float3(0.0), float3(1.0));
    uint n = lp.lut_size;
    float s = float(n - 1u);
    float3 span = max(lp.domain_max.xyz - lp.domain_min.xyz, float3(1e-6));
    float3 x = clamp((src_rgb - lp.domain_min.xyz) / span, float3(0.0), float3(1.0)) * s;
    uint3 i = min(uint3(floor(x)), uint3(n - 2u));
    float3 f = x - float3(i);

    float3 p000 = lut_at(lut_table, i.x, i.y, i.z, n);
    float3 p100 = lut_at(lut_table, i.x + 1u, i.y, i.z, n);
    float3 p010 = lut_at(lut_table, i.x, i.y + 1u, i.z, n);
    float3 p001 = lut_at(lut_table, i.x, i.y, i.z + 1u, n);
    float3 p110 = lut_at(lut_table, i.x + 1u, i.y + 1u, i.z, n);
    float3 p101 = lut_at(lut_table, i.x + 1u, i.y, i.z + 1u, n);
    float3 p011 = lut_at(lut_table, i.x, i.y + 1u, i.z + 1u, n);
    float3 p111 = lut_at(lut_table, i.x + 1u, i.y + 1u, i.z + 1u, n);

    float3 lut_out;
    if (lp.tetrahedral != 0u) {
        float fx = f.x;
        float fy = f.y;
        float fz = f.z;
        if (fx >= fy) {
            if (fy >= fz) {
                lut_out = p000 + fx * (p100 - p000) + fy * (p110 - p100) + fz * (p111 - p110);
            } else if (fx >= fz) {
                lut_out = p000 + fx * (p100 - p000) + fz * (p101 - p100) + fy * (p111 - p101);
            } else {
                lut_out = p000 + fz * (p001 - p000) + fx * (p101 - p001) + fy * (p111 - p101);
            }
        } else if (fx >= fz) {
            lut_out = p000 + fy * (p010 - p000) + fx * (p110 - p010) + fz * (p111 - p110);
        } else if (fy >= fz) {
            lut_out = p000 + fy * (p010 - p000) + fz * (p011 - p010) + fx * (p111 - p011);
        } else {
            lut_out = p000 + fz * (p001 - p000) + fy * (p011 - p001) + fx * (p111 - p011);
        }
    } else {
        float3 c00 = mix(p000, p100, f.x);
        float3 c10 = mix(p010, p110, f.x);
        float3 c01 = mix(p001, p101, f.x);
        float3 c11 = mix(p011, p111, f.x);
        lut_out = mix(mix(c00, c10, f.y), mix(c01, c11, f.y), f.z);
    }

    float amt = clamp(lp.amount, 0.0, 1.0);
    float3 blended = (src_rgb + (clamp(lut_out, float3(0.0), float3(1.0)) - src_rgb) * amt) * a;
    float3 out_rgb = clamp(floor(blended + 0.5), float3(0.0), float3(a)) / 255.0;
    dst_tex.write(float4(out_rgb, a / 255.0), gid);
}

kernel void cs_composite_over(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::read> dst_snap [[texture(1)]],
    texture2d<float, access::write> dst_tex [[texture(2)]],
    constant CompositeParams& cp [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= cp.dst_width || gid.y >= cp.dst_height) {
        return;
    }
    float4 d = dst_snap.read(gid);
    int sx = int(gid.x) - cp.dst_x;
    int sy = int(gid.y) - cp.dst_y;
    if (sx >= 0 && sx < int(cp.src_width) && sy >= 0 && sy < int(cp.src_height)) {
        float4 s = src_tex.read(uint2(uint(sx), uint(sy))) * cp.opacity;
        float4 out_px = clamp(s + d * (1.0 - s.a), 0.0, 1.0);
        dst_tex.write(out_px, gid);
    } else {
        dst_tex.write(d, gid);
    }
}

kernel void cs_rgba_to_bgra_surface(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_bgra [[texture(1)]],
    constant SurfaceOutParams& sp [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= sp.width || gid.y >= sp.height) {
        return;
    }
    // Premultiplied RGBA8 composited over opaque black; Metal converts RGBA float4 into BGRA8Unorm hardware bytes.
    float4 px = clamp(src_tex.read(gid), 0.0, 1.0);
    dst_bgra.write(float4(px.rgb, 1.0), gid);
}

// BT.709 RGB -> YCbCr helpers (SDR HD standard).
static inline float rgb_to_y709(float3 rgb) {
    return 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
}

static inline float2 rgb_to_cbcr709(float3 rgb) {
    float y = rgb_to_y709(rgb);
    return float2((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748);
}

// Fused single-pass 2x2 BT.709 RGBA -> NV12 (reads each source pixel once, writes 4 Y + 1 UV).
kernel void cs_rgba_to_nv12(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_y [[texture(1)]],
    texture2d<float, access::write> dst_uv [[texture(2)]],
    constant YuvOutParams& yp [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    uint cw = yp.width / 2u;
    uint ch = yp.height / 2u;
    if (gid.x >= cw || gid.y >= ch) {
        return;
    }
    uint2 base = gid * 2u;
    float3 c00 = clamp(src_tex.read(base).rgb, 0.0, 1.0);
    float3 c10 = clamp(src_tex.read(base + uint2(1u, 0u)).rgb, 0.0, 1.0);
    float3 c01 = clamp(src_tex.read(base + uint2(0u, 1u)).rgb, 0.0, 1.0);
    float3 c11 = clamp(src_tex.read(base + uint2(1u, 1u)).rgb, 0.0, 1.0);

    float y_scale = (yp.full_range != 0u) ? 255.0 : 219.0;
    float y_off = (yp.full_range != 0u) ? 0.0 : 16.0;
    dst_y.write(float4(clamp((y_off + rgb_to_y709(c00) * y_scale) / 255.0, 0.0, 1.0), 0.0, 0.0, 1.0), base);
    dst_y.write(float4(clamp((y_off + rgb_to_y709(c10) * y_scale) / 255.0, 0.0, 1.0), 0.0, 0.0, 1.0), base + uint2(1u, 0u));
    dst_y.write(float4(clamp((y_off + rgb_to_y709(c01) * y_scale) / 255.0, 0.0, 1.0), 0.0, 0.0, 1.0), base + uint2(0u, 1u));
    dst_y.write(float4(clamp((y_off + rgb_to_y709(c11) * y_scale) / 255.0, 0.0, 1.0), 0.0, 0.0, 1.0), base + uint2(1u, 1u));

    float3 avg_rgb = 0.25 * (c00 + c10 + c01 + c11);
    float2 cbcr = rgb_to_cbcr709(avg_rgb);
    float2 uv8 = (yp.full_range != 0u) ? (128.0 + cbcr * 255.0) : (128.0 + cbcr * 224.0);
    float2 norm = clamp(uv8 / 255.0, 0.0, 1.0);
    dst_uv.write(float4(norm.x, norm.y, 0.0, 1.0), gid);
}

// Fused single-pass 2x2 BT.709 RGBA -> P010 (10-bit limited-range in upper 10 bits of uint16).
kernel void cs_rgba_to_p010(
    texture2d<float, access::read> src_tex [[texture(0)]],
    texture2d<float, access::write> dst_y [[texture(1)]],
    texture2d<float, access::write> dst_uv [[texture(2)]],
    constant YuvOutParams& yp [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    uint cw = yp.width / 2u;
    uint ch = yp.height / 2u;
    if (gid.x >= cw || gid.y >= ch) {
        return;
    }
    uint2 base = gid * 2u;
    float3 c00 = clamp(src_tex.read(base).rgb, 0.0, 1.0);
    float3 c10 = clamp(src_tex.read(base + uint2(1u, 0u)).rgb, 0.0, 1.0);
    float3 c01 = clamp(src_tex.read(base + uint2(0u, 1u)).rgb, 0.0, 1.0);
    float3 c11 = clamp(src_tex.read(base + uint2(1u, 1u)).rgb, 0.0, 1.0);

    float y00 = clamp(round(64.0 + rgb_to_y709(c00) * 876.0), 0.0, 1023.0) * (64.0 / 65535.0);
    float y10 = clamp(round(64.0 + rgb_to_y709(c10) * 876.0), 0.0, 1023.0) * (64.0 / 65535.0);
    float y01 = clamp(round(64.0 + rgb_to_y709(c01) * 876.0), 0.0, 1023.0) * (64.0 / 65535.0);
    float y11 = clamp(round(64.0 + rgb_to_y709(c11) * 876.0), 0.0, 1023.0) * (64.0 / 65535.0);
    dst_y.write(float4(y00, 0.0, 0.0, 1.0), base);
    dst_y.write(float4(y10, 0.0, 0.0, 1.0), base + uint2(1u, 0u));
    dst_y.write(float4(y01, 0.0, 0.0, 1.0), base + uint2(0u, 1u));
    dst_y.write(float4(y11, 0.0, 0.0, 1.0), base + uint2(1u, 1u));

    float3 avg_rgb = 0.25 * (c00 + c10 + c01 + c11);
    float2 cbcr = rgb_to_cbcr709(avg_rgb);
    float2 uv10 = clamp(round(512.0 + cbcr * 896.0), 0.0, 1023.0);
    float2 norm16 = (uv10 * 64.0) / 65535.0;
    dst_uv.write(float4(norm16.x, norm16.y, 0.0, 1.0), gid);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurUniforms {
    width: u32,
    height: u32,
    radius: u32,
    axis: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ColorMatrixUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    row0: [f32; 4],
    row1: [f32; 4],
    row2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Lut3dUniforms {
    width: u32,
    height: u32,
    lut_size: u32,
    tetrahedral: u32,
    domain_min: [f32; 4],
    domain_max: [f32; 4],
    amount: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompositeUniforms {
    dst_width: u32,
    dst_height: u32,
    src_width: u32,
    src_height: u32,
    dst_x: i32,
    dst_y: i32,
    opacity: f32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SurfaceOutUniforms {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct YuvOutUniforms {
    width: u32,
    height: u32,
    full_range: u32,
    _pad: u32,
}

const BLUR_SEGMENT: u32 = 64;
const MAX_POOLED_TEXTURES_PER_KEY: usize = 16;

struct MetalSurface {
    texture: Texture,
    width: u32,
    height: u32,
    format: MTLPixelFormat,
    is_mask: bool,
}

/// Native Apple Silicon Metal [`RenderExecutor`] operating on shared unified memory
/// with zero-copy `CVMetalTextureCache` output into `IOSurface` VideoToolbox pixel buffers.
///
/// Embedded MSL shader libraries and pipeline states are compiled lazily on first
/// use so `MetalComputeExecutor::new()` does not pay for unused kernels.
pub struct MetalComputeExecutor {
    device: Device,
    queue: CommandQueue,
    raster2d_pipeline: OnceLock<Result<raster2d::MetalRaster2dPipeline, String>>,
    scene3d: scene3d::MetalScene3d,
    compute_lib: OnceLock<Result<metal::Library, String>>,
    box_blur_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    color_matrix_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    lut3d_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    composite_over_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    surface_out_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    nv12_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    p010_pipeline: OnceLock<Result<ComputePipelineState, String>>,
    texture_pool: Mutex<HashMap<(u32, u32, u64), Vec<Texture>>>,
    texture_cache: Mutex<MetalTextureCache>,
    cpu_ref: TinySkiaBackend,
    gpu_frames: AtomicU64,
    cpu_fallback_frames: AtomicU64,
    last_cpu_fallback_reason: Mutex<Option<String>>,
    zero_copy_frames: AtomicU64,
    native_raster2d_passes: AtomicU64,
    cpu_raster2d_passes: AtomicU64,
    gpu_submit_readback_ns: AtomicU64,
}

impl MetalComputeExecutor {
    /// Initialize the default system Metal device and bind a `CVMetalTextureCache`
    /// for zero-copy `IOSurface` VideoToolbox output. Embedded MSL libraries and
    /// pipeline states compile lazily on first use.
    pub fn new() -> Result<Self, RasterError> {
        let device = Device::system_default().ok_or_else(|| {
            RasterError::Init("No Metal GPU device available on this macOS host".into())
        })?;
        let queue = device.new_command_queue();

        let device_ptr: *mut c_void = device.as_ptr().cast();
        let texture_cache = MetalTextureCache::new(device_ptr).map_err(|e| {
            RasterError::Init(format!("CVMetalTextureCache initialization failed: {e}"))
        })?;

        Ok(Self {
            device,
            queue,
            raster2d_pipeline: OnceLock::new(),
            scene3d: Default::default(),
            compute_lib: OnceLock::new(),
            box_blur_pipeline: OnceLock::new(),
            color_matrix_pipeline: OnceLock::new(),
            lut3d_pipeline: OnceLock::new(),
            composite_over_pipeline: OnceLock::new(),
            surface_out_pipeline: OnceLock::new(),
            nv12_pipeline: OnceLock::new(),
            p010_pipeline: OnceLock::new(),
            texture_pool: Mutex::new(HashMap::new()),
            texture_cache: Mutex::new(texture_cache),
            // Raster passes draw text, so this needs the bundled default font.
            cpu_ref: TinySkiaBackend::new(),
            gpu_frames: AtomicU64::new(0),
            cpu_fallback_frames: AtomicU64::new(0),
            last_cpu_fallback_reason: Mutex::new(None),
            zero_copy_frames: AtomicU64::new(0),
            native_raster2d_passes: AtomicU64::new(0),
            cpu_raster2d_passes: AtomicU64::new(0),
            gpu_submit_readback_ns: AtomicU64::new(0),
        })
    }

    fn compute_lib(&self) -> Result<&metal::Library, ExecutionError> {
        self.compute_lib
            .get_or_init(|| {
                let opts = CompileOptions::new();
                self.device
                    .new_library_with_source(METAL_COMPUTE_MSL, &opts)
                    .map_err(|e| format!("Metal MSL compile error: {e}"))
            })
            .as_ref()
            .map_err(|msg| ExecutionError::SubmissionFailed {
                pass: crate::render_ir::PassId(0),
                reason: msg.clone(),
            })
    }

    fn lazy_pso<'a>(
        &'a self,
        cell: &'a OnceLock<Result<ComputePipelineState, String>>,
        name: &str,
    ) -> Result<&'a ComputePipelineState, ExecutionError> {
        if let Some(res) = cell.get() {
            return res
                .as_ref()
                .map_err(|msg| ExecutionError::SubmissionFailed {
                    pass: crate::render_ir::PassId(0),
                    reason: msg.clone(),
                });
        }
        let lib = self.compute_lib()?;
        cell.get_or_init(|| {
            let func = lib
                .get_function(name, None)
                .map_err(|e| format!("Missing Metal compute function '{name}': {e}"))?;
            self.device
                .new_compute_pipeline_state_with_function(&func)
                .map_err(|e| format!("Metal compute pipeline '{name}' failed: {e}"))
        })
        .as_ref()
        .map_err(|msg| ExecutionError::SubmissionFailed {
            pass: crate::render_ir::PassId(0),
            reason: msg.clone(),
        })
    }

    fn raster2d_pipeline(&self) -> Result<&raster2d::MetalRaster2dPipeline, ExecutionError> {
        self.raster2d_pipeline
            .get_or_init(|| {
                raster2d::MetalRaster2dPipeline::new(&self.device).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|msg| ExecutionError::SubmissionFailed {
                pass: crate::render_ir::PassId(0),
                reason: msg.clone(),
            })
    }

    fn release_instance_buffers(&self, buffers: Vec<metal::Buffer>) {
        if buffers.is_empty() {
            return;
        }
        if let Some(Ok(pipe)) = self.raster2d_pipeline.get() {
            pipe.release_instance_buffers(buffers);
        }
    }

    /// Return whether `scene` can be rasterized directly by the native Metal
    /// `Raster2D` pipeline without falling back to the single-threaded CPU
    /// reference renderer.
    pub fn supports_native_scene(scene: &Scene) -> bool {
        raster2d::try_compile_nodes(&scene.nodes).is_some()
    }

    pub fn with_image_cache_bytes(mut self, max_bytes: usize) -> Self {
        self.cpu_ref = self.cpu_ref.with_image_cache_bytes(max_bytes);
        self
    }

    pub fn with_security_policy(mut self, policy: crate::security::MediaSecurityPolicy) -> Self {
        self.cpu_ref = self.cpu_ref.with_security_policy(policy);
        self
    }

    pub fn device_name(&self) -> String {
        self.device.name().to_string()
    }

    /// Number of frames rendered directly into `IOSurface`-backed hardware pixel buffers
    /// without CPU readback.
    pub fn zero_copy_frames(&self) -> u64 {
        self.zero_copy_frames.load(Ordering::Relaxed)
    }

    /// Number of `Raster2D` passes executed natively via the Metal render pipeline.
    pub fn native_raster2d_passes(&self) -> u64 {
        self.native_raster2d_passes.load(Ordering::Relaxed)
    }

    /// Number of `Raster2D` passes that fell back to CPU `tiny-skia` rasterization.
    pub fn cpu_raster2d_passes(&self) -> u64 {
        self.cpu_raster2d_passes.load(Ordering::Relaxed)
    }

    fn record_execution_stats(&self, report: &ExecutionReport, zero_copy: bool, elapsed: Duration) {
        if report.gpu_passes > 0 {
            self.gpu_frames.fetch_add(1, Ordering::Relaxed);
        } else {
            self.cpu_fallback_frames.fetch_add(1, Ordering::Relaxed);
            // A CPU island names its reason; a whole CPU raster pass does not.
            let reason = report.fallback_reasons.first().cloned().unwrap_or_else(|| {
                "the scene has content the Metal rasterizer does not draw".into()
            });
            if let Ok(mut last) = self.last_cpu_fallback_reason.lock() {
                *last = Some(reason);
            }
        }
        if zero_copy {
            self.zero_copy_frames.fetch_add(1, Ordering::Relaxed);
        }
        let ns = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.gpu_submit_readback_ns.fetch_add(ns, Ordering::Relaxed);
    }

    fn acquire_shared_texture(&self, width: u32, height: u32, format: MTLPixelFormat) -> Texture {
        let key = (width, height, format as u64);
        if let Ok(mut pool) = self.texture_pool.lock() {
            if let Some(bucket) = pool.get_mut(&key) {
                if let Some(tex) = bucket.pop() {
                    return tex;
                }
            }
        }
        self.new_shared_texture(width, height, format)
    }

    fn new_shared_texture(&self, width: u32, height: u32, format: MTLPixelFormat) -> Texture {
        let desc = TextureDescriptor::new();
        desc.set_texture_type(MTLTextureType::D2);
        desc.set_pixel_format(format);
        desc.set_width(u64::from(width));
        desc.set_height(u64::from(height));
        desc.set_mipmap_level_count(1);
        desc.set_storage_mode(MTLStorageMode::Shared);
        desc.set_usage(
            MTLTextureUsage::ShaderRead
                | MTLTextureUsage::ShaderWrite
                | MTLTextureUsage::RenderTarget,
        );
        self.device.new_texture(&desc)
    }

    fn release_surfaces(
        &self,
        surfaces: BTreeMap<ResourceId, MetalSurface>,
        extra: Vec<MetalSurface>,
    ) {
        if let Ok(mut pool) = self.texture_pool.lock() {
            for surf in surfaces.into_values().chain(extra) {
                let key = (surf.width, surf.height, surf.format as u64);
                let bucket = pool.entry(key).or_default();
                if bucket.len() < MAX_POOLED_TEXTURES_PER_KEY {
                    bucket.push(surf.texture);
                }
            }
        }
    }

    /// Replaces the surface's texture with a new one holding `bytes`.
    ///
    /// The CPU never writes into a texture the GPU may have used: on the
    /// virtualized adapter of macOS CI runners, reading a pooled texture back
    /// after such a write returned pixels of an earlier frame.
    fn upload(&self, surface: &mut MetalSurface, bytes: &[u8]) {
        let (width, height) = (u64::from(surface.width), u64::from(surface.height));
        let texture = self.new_shared_texture(surface.width, surface.height, surface.format);
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width,
                height,
                depth: 1,
            },
        };
        let row_bytes = if surface.is_mask { width } else { width * 4 };
        texture.replace_region(region, 0, bytes.as_ptr().cast(), row_bytes);
        surface.texture = texture;
    }

    fn readback_rgba(&self, tex: &Texture, width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: u64::from(width),
                height: u64::from(height),
                depth: 1,
            },
        };
        tex.get_bytes(out.as_mut_ptr().cast(), u64::from(width) * 4, region, 0);
        out
    }

    fn readback_mask(&self, tex: &Texture, width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0u8; (width as usize) * (height as usize)];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: u64::from(width),
                height: u64::from(height),
                depth: 1,
            },
        };
        tex.get_bytes(out.as_mut_ptr().cast(), u64::from(width), region, 0);
        out
    }

    fn dispatch_2d(
        &self,
        cmd: &metal::CommandBufferRef,
        pipeline: &ComputePipelineState,
        textures: &[&TextureRef],
        uniform_bytes: &[u8],
        width: u32,
        height: u32,
    ) {
        let enc = cmd.new_compute_command_encoder();
        enc.set_compute_pipeline_state(pipeline);
        for (idx, tex) in textures.iter().enumerate() {
            enc.set_texture(idx as u64, Some(*tex));
        }
        enc.set_bytes(0, uniform_bytes.len() as u64, uniform_bytes.as_ptr().cast());
        let tw = 8u64;
        let th = 8u64;
        let groups = MTLSize {
            width: u64::from(width).div_ceil(tw),
            height: u64::from(height).div_ceil(th),
            depth: 1,
        };
        let tpg = MTLSize {
            width: tw,
            height: th,
            depth: 1,
        };
        enc.dispatch_thread_groups(groups, tpg);
        enc.end_encoding();
    }

    #[allow(clippy::type_complexity)]
    fn execute_plan_to_surface(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
    ) -> Result<
        (
            BTreeMap<ResourceId, MetalSurface>,
            Vec<MetalSurface>,
            Vec<metal::Buffer>,
            ResourceId,
            ExecutionReport,
            Option<CommandBuffer>,
        ),
        ExecutionError,
    > {
        let caps = <Self as RenderExecutor>::capabilities(self);
        if let Err(crate::render_ir::GraphValidationError::MissingCapabilities { pass, missing }) =
            plan.check_capabilities(caps.flags)
        {
            return Err(ExecutionError::UnsupportedCapability {
                backend: caps.backend_name,
                pass,
                missing,
            });
        }

        let mut surfaces: BTreeMap<ResourceId, MetalSurface> = BTreeMap::new();
        let mut scratch_surfaces: Vec<MetalSurface> = Vec::new();
        let mut used_buffers: Vec<metal::Buffer> = Vec::new();
        for res in &plan.graph.resources {
            // Metal aborts the process for a texture over its limit.
            let refused = if res.width == 0 || res.height == 0 {
                Some(format!(
                    "invalid resource dimensions {}x{}",
                    res.width, res.height
                ))
            } else if res.width.max(res.height) > MAX_DIMENSION {
                Some(format!(
                    "{}x{} pixels exceed the Metal texture limit of {MAX_DIMENSION}",
                    res.width, res.height
                ))
            } else {
                None
            };
            if let Some(reason) = refused {
                self.release_surfaces(surfaces, scratch_surfaces);
                return Err(ExecutionError::ResourceAllocation {
                    resource: res.id,
                    reason,
                });
            }
            let fmt = if res.format.is_mask() {
                MTLPixelFormat::R8Unorm
            } else {
                MTLPixelFormat::RGBA8Unorm
            };
            let tex = self.acquire_shared_texture(res.width, res.height, fmt);
            surfaces.insert(
                res.id,
                MetalSurface {
                    texture: tex,
                    width: res.width,
                    height: res.height,
                    format: fmt,
                    is_mask: res.format.is_mask(),
                },
            );
        }

        let mut report = ExecutionReport {
            backend_name: caps.backend_name,
            passes_executed: 0,
            gpu_passes: 0,
            compute_passes: 0,
            cpu_island_passes: 0,
            cpu_island_pixels: 0,
            cpu_island_upload_bytes: 0,
            transient_pool_slots: plan.transient_pool_slots,
            peak_transient_bytes: plan.peak_transient_bytes,
            fallback_reasons: Vec::new(),
        };

        let mut pending_cmd: Option<CommandBuffer> = None;
        let flush_gpu =
            |pending: &mut Option<CommandBuffer>, pass| wait_for_pending(pending.take(), pass);

        for &pid in &plan.pass_order {
            let pass = plan
                .graph
                .pass(pid)
                .expect("scheduled pass must exist in graph");
            let dst_id = pass.writes[0];

            match &pass.op {
                PassOp::PathMask { path_d, transform } => {
                    flush_gpu(&mut pending_cmd, pid)?;
                    let path = svgpath_to_tiny_skia(path_d).ok_or_else(|| {
                        ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "invalid SVG path in PathMask".into(),
                        }
                    })?;
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "PathMask destination missing".into(),
                            })?;
                    if !dst.is_mask {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "PathMask destination is not R8Unorm".into(),
                        });
                    }
                    let mut tmp = Pixmap::new(dst.width, dst.height).ok_or_else(|| {
                        ExecutionError::ResourceAllocation {
                            resource: dst_id,
                            reason: "failed to allocate mask pixmap".into(),
                        }
                    })?;
                    let mut paint = Paint::default();
                    paint.set_color(tiny_skia::Color::WHITE);
                    paint.anti_alias = true;
                    tmp.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        transform.to_tiny_skia(),
                        None,
                    );
                    let mask: Vec<u8> = tmp.data().chunks_exact(4).map(|p| p[3]).collect();
                    self.upload(
                        surfaces
                            .get_mut(&dst_id)
                            .expect("destination checked above"),
                        &mask,
                    );
                }

                PassOp::Raster2D {
                    scene,
                    clear,
                    path_mask,
                } => {
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Raster2D destination missing".into(),
                            })?;
                    let (w, h) = (dst.width, dst.height);
                    if path_mask.is_none() {
                        if let Some(instances) = raster2d::try_compile_nodes(&scene.nodes) {
                            let cmd = pending_cmd
                                .get_or_insert_with(|| self.queue.new_command_buffer().to_owned());
                            if let Some(buf) = self.raster2d_pipeline()?.encode(
                                &self.device,
                                cmd,
                                dst.texture.as_ref(),
                                w,
                                h,
                                *clear,
                                &instances,
                            ) {
                                used_buffers.push(buf);
                            }
                            self.native_raster2d_passes.fetch_add(1, Ordering::Relaxed);
                            report.gpu_passes += 1;
                            report.passes_executed += 1;
                            continue;
                        }
                    }
                    flush_gpu(&mut pending_cmd, pid)?;
                    self.cpu_raster2d_passes.fetch_add(1, Ordering::Relaxed);
                    let mask_bytes = match path_mask {
                        Some(mid) => {
                            let ms = surfaces.get(mid).ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "path_mask resource missing".into(),
                                }
                            })?;
                            Some((
                                self.readback_mask(&ms.texture, ms.width, ms.height),
                                ms.width,
                                ms.height,
                            ))
                        }
                        None => None,
                    };
                    let mut pm =
                        Pixmap::new(w, h).ok_or_else(|| ExecutionError::ResourceAllocation {
                            resource: dst_id,
                            reason: "failed to allocate raster pixmap".into(),
                        })?;
                    match clear {
                        ClearOp::Clear(c) => pm.fill(c.to_tiny_skia_color()),
                        ClearOp::Load => {
                            let existing = self.readback_rgba(&dst.texture, w, h);
                            pm.data_mut().copy_from_slice(&existing);
                        }
                        ClearOp::DontCare => {}
                    }
                    if let Some((mbytes, mw, mh)) = mask_bytes {
                        if mw != w || mh != h {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "path mask dimensions mismatch".into(),
                            });
                        }
                        let mut layer_pm = Pixmap::new(w, h).ok_or_else(|| {
                            ExecutionError::ResourceAllocation {
                                resource: dst_id,
                                reason: "failed to allocate masked layer".into(),
                            }
                        })?;
                        self.cpu_ref.render_nodes_into_pixmap(
                            &mut layer_pm,
                            &scene.nodes,
                            config.fps,
                        )?;
                        for (px, &m) in layer_pm.data_mut().chunks_exact_mut(4).zip(mbytes.iter()) {
                            if m == 0 {
                                px.fill(0);
                            } else if m < 255 {
                                let f = u16::from(m);
                                for ch in px.iter_mut() {
                                    *ch = ((u16::from(*ch) * f + 127) / 255) as u8;
                                }
                            }
                        }
                        pm.draw_pixmap(
                            0,
                            0,
                            layer_pm.as_ref(),
                            &tiny_skia::PixmapPaint::default(),
                            Transform::identity(),
                            None,
                        );
                    } else {
                        self.cpu_ref
                            .render_nodes_into_pixmap(&mut pm, &scene.nodes, config.fps)?;
                    }
                    self.upload(
                        surfaces
                            .get_mut(&dst_id)
                            .expect("destination checked above"),
                        pm.data(),
                    );
                }

                PassOp::Scene3D { scene, viewport } => {
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Scene3D destination missing".into(),
                            })?;
                    let cmd = pending_cmd
                        .get_or_insert_with(|| self.queue.new_command_buffer().to_owned());
                    self.scene3d
                        .encode(&self.device, cmd, dst.texture.as_ref(), scene, viewport)
                        .map_err(|reason| ExecutionError::SubmissionFailed { pass: pid, reason })?;
                    report.gpu_passes += 1;
                }

                // Lowering only emits this for executors with `PROCEDURAL_NOISE`.
                PassOp::FractalNoise { .. } => {
                    return Err(ExecutionError::UnsupportedCapability {
                        backend: caps.backend_name,
                        pass: pid,
                        missing: vec!["procedural_noise"],
                    });
                }

                PassOp::CpuIsland {
                    scene,
                    bounds,
                    reason,
                } => {
                    flush_gpu(&mut pending_cmd, pid)?;
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "CpuIsland destination missing".into(),
                            })?;
                    let (w, h) = (dst.width, dst.height);
                    let nodes = if let Some(b) = bounds {
                        vec![SceneNode::Group {
                            transform: Transform2D::translate(-b.x, -b.y),
                            opacity: 1.0,
                            children: scene.nodes.clone(),
                        }]
                    } else {
                        scene.nodes.clone()
                    };
                    let mut pm =
                        Pixmap::new(w, h).ok_or_else(|| ExecutionError::ResourceAllocation {
                            resource: dst_id,
                            reason: "failed to allocate CpuIsland pixmap".into(),
                        })?;
                    pm.fill(tiny_skia::Color::TRANSPARENT);
                    self.cpu_ref.render_island_into_pixmap(
                        &mut pm,
                        &nodes,
                        config.fps,
                        (config.width, config.height),
                    )?;
                    let bytes = pm.data();
                    self.upload(
                        surfaces
                            .get_mut(&dst_id)
                            .expect("destination checked above"),
                        bytes,
                    );
                    report.cpu_island_passes += 1;
                    report.cpu_island_pixels += u64::from(w) * u64::from(h);
                    report.cpu_island_upload_bytes += bytes.len() as u64;
                    report.fallback_reasons.push(reason.clone());
                }

                PassOp::Compute { kernel, params, .. } => {
                    if !matches!(
                        kernel.as_str(),
                        KERNEL_SEPARABLE_BOX_BLUR_H
                            | KERNEL_SEPARABLE_BOX_BLUR_V
                            | KERNEL_COLOR_MATRIX
                            | KERNEL_LUT_3D
                    ) {
                        return Err(ExecutionError::UnsupportedCapability {
                            backend: caps.backend_name,
                            pass: pid,
                            missing: vec!["compute_kernel"],
                        });
                    }
                    let src_id = pass.reads.first().copied().ok_or_else(|| {
                        ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Compute pass requires read resource".into(),
                        }
                    })?;
                    let src =
                        surfaces
                            .get(&src_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Compute source surface missing".into(),
                            })?;
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Compute destination surface missing".into(),
                            })?;
                    if src.width != dst.width || src.height != dst.height {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Compute source and destination dimensions mismatch".into(),
                        });
                    }

                    let cmd = pending_cmd
                        .get_or_insert_with(|| self.queue.new_command_buffer().to_owned());
                    match kernel.as_str() {
                        KERNEL_SEPARABLE_BOX_BLUR_H | KERNEL_SEPARABLE_BOX_BLUR_V => {
                            let radius = params.first().copied().unwrap_or(0.0).max(0.0) as u32;
                            let axis = u32::from(kernel == KERNEL_SEPARABLE_BOX_BLUR_V);
                            let u = BlurUniforms {
                                width: dst.width,
                                height: dst.height,
                                radius,
                                axis,
                            };
                            // SAFETY: `BlurUniforms` is `#[repr(C)]` POD.
                            let u_bytes = unsafe {
                                std::slice::from_raw_parts(
                                    (&u as *const BlurUniforms).cast::<u8>(),
                                    std::mem::size_of::<BlurUniforms>(),
                                )
                            };
                            let (dispatch_w, dispatch_h) = if axis == 0 {
                                (dst.width.div_ceil(BLUR_SEGMENT), dst.height)
                            } else {
                                (dst.width, dst.height.div_ceil(BLUR_SEGMENT))
                            };
                            let pso = self.lazy_pso(&self.box_blur_pipeline, "cs_box_blur")?;
                            self.dispatch_2d(
                                cmd,
                                pso,
                                &[src.texture.as_ref(), dst.texture.as_ref()],
                                u_bytes,
                                dispatch_w,
                                dispatch_h,
                            );
                        }
                        KERNEL_COLOR_MATRIX => {
                            if params.len() < 12 {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "color_matrix requires 12 matrix floats".into(),
                                });
                            }
                            let u = ColorMatrixUniforms {
                                width: dst.width,
                                height: dst.height,
                                _pad0: 0,
                                _pad1: 0,
                                row0: [params[0], params[1], params[2], params[3]],
                                row1: [params[4], params[5], params[6], params[7]],
                                row2: [params[8], params[9], params[10], params[11]],
                            };
                            // SAFETY: `ColorMatrixUniforms` is `#[repr(C)]` POD.
                            let u_bytes = unsafe {
                                std::slice::from_raw_parts(
                                    (&u as *const ColorMatrixUniforms).cast::<u8>(),
                                    std::mem::size_of::<ColorMatrixUniforms>(),
                                )
                            };
                            let pso =
                                self.lazy_pso(&self.color_matrix_pipeline, "cs_color_matrix")?;
                            self.dispatch_2d(
                                cmd,
                                pso,
                                &[src.texture.as_ref(), dst.texture.as_ref()],
                                u_bytes,
                                dst.width,
                                dst.height,
                            );
                        }
                        KERNEL_LUT_3D => {
                            let decoded = decode_lut3d_params(params).map_err(|reason| {
                                ExecutionError::SubmissionFailed { pass: pid, reason }
                            })?;
                            let table: Vec<[f32; 4]> = decoded
                                .data
                                .iter()
                                .map(|rgb| [rgb[0], rgb[1], rgb[2], 1.0])
                                .collect();
                            let table_bytes =
                                (table.len() * std::mem::size_of::<[f32; 4]>()) as u64;
                            let table_buf = self.device.new_buffer_with_data(
                                table.as_ptr().cast(),
                                table_bytes,
                                MTLResourceOptions::StorageModeShared,
                            );
                            let u = Lut3dUniforms {
                                width: dst.width,
                                height: dst.height,
                                lut_size: decoded.size as u32,
                                tetrahedral: u32::from(decoded.tetrahedral),
                                domain_min: [
                                    decoded.domain_min[0],
                                    decoded.domain_min[1],
                                    decoded.domain_min[2],
                                    0.0,
                                ],
                                domain_max: [
                                    decoded.domain_max[0],
                                    decoded.domain_max[1],
                                    decoded.domain_max[2],
                                    0.0,
                                ],
                                amount: decoded.amount,
                                _pad0: 0.0,
                                _pad1: 0.0,
                                _pad2: 0.0,
                            };
                            // SAFETY: `Lut3dUniforms` is `#[repr(C)]` POD.
                            let u_bytes = unsafe {
                                std::slice::from_raw_parts(
                                    (&u as *const Lut3dUniforms).cast::<u8>(),
                                    std::mem::size_of::<Lut3dUniforms>(),
                                )
                            };
                            let pso = self.lazy_pso(&self.lut3d_pipeline, "cs_lut_3d")?;
                            let enc = cmd.new_compute_command_encoder();
                            enc.set_compute_pipeline_state(pso);
                            enc.set_texture(0, Some(src.texture.as_ref()));
                            enc.set_texture(1, Some(dst.texture.as_ref()));
                            enc.set_bytes(0, u_bytes.len() as u64, u_bytes.as_ptr().cast());
                            enc.set_buffer(1, Some(&table_buf), 0);
                            let tw = 8u64;
                            let th = 8u64;
                            let groups = MTLSize {
                                width: u64::from(dst.width).div_ceil(tw),
                                height: u64::from(dst.height).div_ceil(th),
                                depth: 1,
                            };
                            let tpg = MTLSize {
                                width: tw,
                                height: th,
                                depth: 1,
                            };
                            enc.dispatch_thread_groups(groups, tpg);
                            enc.end_encoding();
                        }
                        _ => unreachable!(),
                    }
                    report.compute_passes += 1;
                    report.gpu_passes += 1;
                }

                PassOp::Composite {
                    source,
                    opacity,
                    blend_mode,
                    region,
                } => {
                    let src =
                        surfaces
                            .get(source)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Composite source missing".into(),
                            })?;
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Composite destination missing".into(),
                            })?;
                    let (dx, dy) = match region {
                        Some(r) => (r.x.round() as i32, r.y.round() as i32),
                        None => (0, 0),
                    };

                    if *blend_mode == BlendMode::Normal {
                        let cmd = pending_cmd
                            .get_or_insert_with(|| self.queue.new_command_buffer().to_owned());
                        let dst_snap = self.acquire_shared_texture(
                            dst.width,
                            dst.height,
                            MTLPixelFormat::RGBA8Unorm,
                        );
                        let blit = cmd.new_blit_command_encoder();
                        blit.copy_from_texture(
                            dst.texture.as_ref(),
                            0,
                            0,
                            MTLOrigin { x: 0, y: 0, z: 0 },
                            MTLSize {
                                width: u64::from(dst.width),
                                height: u64::from(dst.height),
                                depth: 1,
                            },
                            dst_snap.as_ref(),
                            0,
                            0,
                            MTLOrigin { x: 0, y: 0, z: 0 },
                        );
                        blit.end_encoding();

                        let cp = CompositeUniforms {
                            dst_width: dst.width,
                            dst_height: dst.height,
                            src_width: src.width,
                            src_height: src.height,
                            dst_x: dx,
                            dst_y: dy,
                            opacity: *opacity,
                            _pad: 0,
                        };
                        // SAFETY: `CompositeUniforms` is `#[repr(C)]` POD.
                        let u_bytes = unsafe {
                            std::slice::from_raw_parts(
                                (&cp as *const CompositeUniforms).cast::<u8>(),
                                std::mem::size_of::<CompositeUniforms>(),
                            )
                        };
                        let pso =
                            self.lazy_pso(&self.composite_over_pipeline, "cs_composite_over")?;
                        self.dispatch_2d(
                            cmd,
                            pso,
                            &[
                                src.texture.as_ref(),
                                dst_snap.as_ref(),
                                dst.texture.as_ref(),
                            ],
                            u_bytes,
                            dst.width,
                            dst.height,
                        );
                        scratch_surfaces.push(MetalSurface {
                            texture: dst_snap,
                            width: dst.width,
                            height: dst.height,
                            format: MTLPixelFormat::RGBA8Unorm,
                            is_mask: false,
                        });
                        report.gpu_passes += 1;
                    } else {
                        flush_gpu(&mut pending_cmd, pid)?;
                        let src_bytes = self.readback_rgba(&src.texture, src.width, src.height);
                        let dst_bytes = self.readback_rgba(&dst.texture, dst.width, dst.height);
                        let mut src_pm = Pixmap::new(src.width, src.height).expect("valid dims");
                        src_pm.data_mut().copy_from_slice(&src_bytes);
                        let mut dst_pm = Pixmap::new(dst.width, dst.height).expect("valid dims");
                        dst_pm.data_mut().copy_from_slice(&dst_bytes);
                        composite_custom_psd_blend(
                            &mut dst_pm,
                            &src_pm,
                            blend_mode.to_color_blend_mode(),
                            *opacity,
                            dx,
                            dy,
                        );
                        self.upload(
                            surfaces
                                .get_mut(&dst_id)
                                .expect("destination checked above"),
                            dst_pm.data(),
                        );
                    }
                }

                PassOp::Copy { source, dst_origin } => {
                    let src =
                        surfaces
                            .get(source)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Copy source missing".into(),
                            })?;
                    let dst =
                        surfaces
                            .get(&dst_id)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Copy destination missing".into(),
                            })?;
                    let cmd = pending_cmd
                        .get_or_insert_with(|| self.queue.new_command_buffer().to_owned());
                    let blit = cmd.new_blit_command_encoder();
                    blit.copy_from_texture(
                        src.texture.as_ref(),
                        0,
                        0,
                        MTLOrigin { x: 0, y: 0, z: 0 },
                        MTLSize {
                            width: u64::from(src.width),
                            height: u64::from(src.height),
                            depth: 1,
                        },
                        dst.texture.as_ref(),
                        0,
                        0,
                        MTLOrigin {
                            x: u64::from(dst_origin[0]),
                            y: u64::from(dst_origin[1]),
                            z: 0,
                        },
                    );
                    blit.end_encoding();
                    report.gpu_passes += 1;
                }
            }

            report.passes_executed += 1;
        }

        let out_id = plan
            .graph
            .output
            .ok_or(crate::render_ir::GraphValidationError::MissingOutput)?;
        Ok((
            surfaces,
            scratch_surfaces,
            used_buffers,
            out_id,
            report,
            pending_cmd,
        ))
    }

    /// Lower a `Scene` and execute it directly on Apple Silicon Metal into an
    /// `IOSurface`-backed VideoToolbox [`HardwarePixelBuffer`] with zero CPU readback.
    pub fn render_scene_into_pixel_buffer(
        &self,
        scene: &Scene,
        config: &FrameConfig,
        pb: &HardwarePixelBuffer,
    ) -> Result<(), RasterError> {
        let started = Instant::now();
        let caps = <Self as RenderExecutor>::capabilities(self);
        let plan = lower_scene_to_plan(
            scene,
            config,
            &LowerOptions {
                max_texture_dimension_2d: caps.max_texture_dimension_2d,
                capabilities: caps.flags,
                msaa_samples: 1,
            },
        )
        .map_err(ExecutionError::from)?;
        let report = self.execute_plan_into_pixel_buffer(&plan, config, pb)?;
        self.record_execution_stats(&report, true, started.elapsed());
        Ok(())
    }

    /// Execute `plan` on Apple Silicon Metal and write the output directly into an
    /// `IOSurface`-backed VideoToolbox [`HardwarePixelBuffer`] (`BGRA8Unorm`) with
    /// zero CPU readback and zero CPU RGBA->BGRA swizzling.
    pub(crate) fn execute_plan_into_pixel_buffer(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
        pb: &HardwarePixelBuffer,
    ) -> Result<ExecutionReport, ExecutionError> {
        let (surfaces, scratch_surfaces, used_buffers, out_id, report, pending_cmd) =
            self.execute_plan_to_surface(plan, config)?;
        let out_surf = match surfaces.get(&out_id) {
            Some(s) => s,
            None => {
                let completed = wait_for_pending(pending_cmd, last_pass(plan));
                self.release_instance_buffers(used_buffers);
                self.release_surfaces(surfaces, scratch_surfaces);
                completed?;
                return Err(ExecutionError::ResourceAllocation {
                    resource: out_id,
                    reason: "missing Metal output surface".into(),
                });
            }
        };
        if out_surf.width != pb.width() || out_surf.height != pb.height() {
            let reason = format!(
                "output surface {}x{} does not match HardwarePixelBuffer {}x{}",
                out_surf.width,
                out_surf.height,
                pb.width(),
                pb.height()
            );
            let completed = wait_for_pending(pending_cmd, last_pass(plan));
            self.release_instance_buffers(used_buffers);
            self.release_surfaces(surfaces, scratch_surfaces);
            completed?;
            return Err(ExecutionError::SubmissionFailed {
                pass: crate::render_ir::PassId(0),
                reason,
            });
        }

        let cache = self
            .texture_cache
            .lock()
            .map_err(|_| ExecutionError::DeviceLost("MetalTextureCache lock poisoned".into()))?;
        let bound = cache.bind_bgra8_texture(pb).map_err(|e| {
            ExecutionError::DeviceLost(format!("CVMetalTextureCache bind failed: {e}"))
        })?;
        let dst_ptr = bound.mtl_texture_ptr();
        if dst_ptr.is_null() {
            return Err(ExecutionError::DeviceLost(
                "bound CVMetalTexture returned null MTLTexture".into(),
            ));
        }
        // SAFETY: `dst_ptr` is a valid non-null `id<MTLTexture>` retained by `bound` for this scope;
        // `TextureRef::from_ptr` does not increment/release retain counts.
        let dst_tex_ref: &TextureRef = unsafe { TextureRef::from_ptr(dst_ptr.cast()) };

        let sp = SurfaceOutUniforms {
            width: out_surf.width,
            height: out_surf.height,
        };
        // SAFETY: `SurfaceOutUniforms` is `#[repr(C)]` POD.
        let sp_bytes = unsafe {
            std::slice::from_raw_parts(
                (&sp as *const SurfaceOutUniforms).cast::<u8>(),
                std::mem::size_of::<SurfaceOutUniforms>(),
            )
        };
        let cmd = pending_cmd.unwrap_or_else(|| self.queue.new_command_buffer().to_owned());
        let surface_out_pso =
            self.lazy_pso(&self.surface_out_pipeline, "cs_rgba_to_bgra_surface")?;
        self.dispatch_2d(
            &cmd,
            surface_out_pso,
            &[out_surf.texture.as_ref(), dst_tex_ref],
            sp_bytes,
            out_surf.width,
            out_surf.height,
        );
        let completed = commit_and_wait(&cmd, last_pass(plan));
        drop(bound);
        cache.flush();
        self.release_instance_buffers(used_buffers);
        self.release_surfaces(surfaces, scratch_surfaces);
        completed?;

        Ok(report)
    }

    /// Lower a `Scene` and execute it directly on Apple Silicon Metal into a
    /// bi-planar `NV12` or `P010` `IOSurface`-backed VideoToolbox [`HardwarePixelBuffer`]
    /// with zero CPU readback.
    pub fn render_scene_into_biplanar_pixel_buffer(
        &self,
        scene: &Scene,
        config: &FrameConfig,
        pb: &HardwarePixelBuffer,
    ) -> Result<(), RasterError> {
        let started = Instant::now();
        let caps = <Self as RenderExecutor>::capabilities(self);
        let plan = lower_scene_to_plan(
            scene,
            config,
            &LowerOptions {
                max_texture_dimension_2d: caps.max_texture_dimension_2d,
                capabilities: caps.flags,
                msaa_samples: 1,
            },
        )
        .map_err(ExecutionError::from)?;
        let report = self.execute_plan_into_biplanar_pixel_buffer(&plan, config, pb)?;
        self.record_execution_stats(&report, true, started.elapsed());
        Ok(())
    }

    /// Execute `plan` on Metal and convert the output surface into bi-planar
    /// `NV12` (`420v`/`420f`) or 10-bit `P010` (`x420`) BT.709 planes on the GPU.
    pub(crate) fn execute_plan_into_biplanar_pixel_buffer(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
        pb: &HardwarePixelBuffer,
    ) -> Result<ExecutionReport, ExecutionError> {
        let (pipe, full_range) = match pb.pixel_format() {
            HardwarePixelFormat::Nv12VideoRange => {
                (self.lazy_pso(&self.nv12_pipeline, "cs_rgba_to_nv12")?, 0u32)
            }
            HardwarePixelFormat::Nv12FullRange => {
                (self.lazy_pso(&self.nv12_pipeline, "cs_rgba_to_nv12")?, 1u32)
            }
            HardwarePixelFormat::P010VideoRange => {
                (self.lazy_pso(&self.p010_pipeline, "cs_rgba_to_p010")?, 0u32)
            }
            HardwarePixelFormat::Bgra8 => {
                return Err(ExecutionError::SubmissionFailed {
                    pass: crate::render_ir::PassId(0),
                    reason: "biplanar output requires an NV12 or P010 HardwarePixelBuffer".into(),
                });
            }
        };
        let (surfaces, scratch_surfaces, used_buffers, out_id, report, pending_cmd) =
            self.execute_plan_to_surface(plan, config)?;
        let out_surf = match surfaces.get(&out_id) {
            Some(s) => s,
            None => {
                let completed = wait_for_pending(pending_cmd, last_pass(plan));
                self.release_instance_buffers(used_buffers);
                self.release_surfaces(surfaces, scratch_surfaces);
                completed?;
                return Err(ExecutionError::ResourceAllocation {
                    resource: out_id,
                    reason: "missing Metal output surface".into(),
                });
            }
        };
        if out_surf.width != pb.width() || out_surf.height != pb.height() {
            let reason = format!(
                "output surface {}x{} does not match HardwarePixelBuffer {}x{}",
                out_surf.width,
                out_surf.height,
                pb.width(),
                pb.height()
            );
            let completed = wait_for_pending(pending_cmd, last_pass(plan));
            self.release_instance_buffers(used_buffers);
            self.release_surfaces(surfaces, scratch_surfaces);
            completed?;
            return Err(ExecutionError::SubmissionFailed {
                pass: crate::render_ir::PassId(0),
                reason,
            });
        }
        if !out_surf.width.is_multiple_of(2) || !out_surf.height.is_multiple_of(2) {
            let reason = format!(
                "4:2:0 bi-planar conversion requires even dimensions, got {}x{}",
                out_surf.width, out_surf.height
            );
            let completed = wait_for_pending(pending_cmd, last_pass(plan));
            self.release_instance_buffers(used_buffers);
            self.release_surfaces(surfaces, scratch_surfaces);
            completed?;
            return Err(ExecutionError::SubmissionFailed {
                pass: crate::render_ir::PassId(0),
                reason,
            });
        }

        let cache = self
            .texture_cache
            .lock()
            .map_err(|_| ExecutionError::DeviceLost("MetalTextureCache lock poisoned".into()))?;
        let (bound_y, bound_uv) = cache.bind_biplanar_textures(pb).map_err(|e| {
            ExecutionError::DeviceLost(format!("CVMetalTextureCache biplanar bind failed: {e}"))
        })?;
        let y_ptr = bound_y.mtl_texture_ptr();
        let uv_ptr = bound_uv.mtl_texture_ptr();
        if y_ptr.is_null() || uv_ptr.is_null() {
            return Err(ExecutionError::DeviceLost(
                "bound CVMetalTexture plane returned null MTLTexture".into(),
            ));
        }
        // SAFETY: `y_ptr` and `uv_ptr` are valid non-null `id<MTLTexture>` pointers retained
        // by `bound_y`/`bound_uv` for this scope; `TextureRef::from_ptr` does not change retain counts.
        let y_ref: &TextureRef = unsafe { TextureRef::from_ptr(y_ptr.cast()) };
        let uv_ref: &TextureRef = unsafe { TextureRef::from_ptr(uv_ptr.cast()) };

        let yp = YuvOutUniforms {
            width: out_surf.width,
            height: out_surf.height,
            full_range,
            _pad: 0,
        };
        // SAFETY: `YuvOutUniforms` is `#[repr(C)]` POD.
        let yp_bytes = unsafe {
            std::slice::from_raw_parts(
                (&yp as *const YuvOutUniforms).cast::<u8>(),
                std::mem::size_of::<YuvOutUniforms>(),
            )
        };
        let cmd = pending_cmd.unwrap_or_else(|| self.queue.new_command_buffer().to_owned());
        self.dispatch_2d(
            &cmd,
            pipe,
            &[out_surf.texture.as_ref(), y_ref, uv_ref],
            yp_bytes,
            out_surf.width / 2,
            out_surf.height / 2,
        );
        let completed = commit_and_wait(&cmd, last_pass(plan));
        drop(bound_uv);
        drop(bound_y);
        cache.flush();
        self.release_instance_buffers(used_buffers);
        self.release_surfaces(surfaces, scratch_surfaces);
        completed?;

        Ok(report)
    }
}

impl RenderExecutor for MetalComputeExecutor {
    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            backend_name: "metal_apple_silicon",
            flags: CapabilityFlags::RASTER_2D_ANALYTIC
                .union(CapabilityFlags::RASTER_2D_MESH)
                .union(CapabilityFlags::RASTER_2D_IMAGE)
                .union(CapabilityFlags::RASTER_2D_TEXT)
                .union(CapabilityFlags::BLEND_BASIC)
                .union(CapabilityFlags::BLEND_EXTENDED)
                .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
                .union(CapabilityFlags::PATH_MASK)
                .union(CapabilityFlags::COMPUTE_PASS)
                .union(CapabilityFlags::COPY_OP)
                .union(CapabilityFlags::CPU_ISLAND)
                .union(CapabilityFlags::RASTER_EXTENDED)
                .union(CapabilityFlags::SCENE_3D),
            max_texture_dimension_2d: MAX_DIMENSION,
            supported_formats: vec![
                PixelFormat::Rgba8Unorm,
                PixelFormat::Rgba8UnormSrgb,
                PixelFormat::R8Unorm,
            ],
            supports_msaa: false,
            supports_timestamp_queries: false,
        }
    }

    fn execute_plan(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
    ) -> Result<(RgbaImage, ExecutionReport), ExecutionError> {
        let (surfaces, scratch_surfaces, used_buffers, out_id, report, pending_cmd) =
            self.execute_plan_to_surface(plan, config)?;
        let completed = wait_for_pending(pending_cmd, last_pass(plan));
        self.release_instance_buffers(used_buffers);
        if let Err(error) = completed {
            self.release_surfaces(surfaces, scratch_surfaces);
            return Err(error);
        }
        let out = match surfaces.get(&out_id) {
            Some(s) => s,
            None => {
                self.release_surfaces(surfaces, scratch_surfaces);
                return Err(ExecutionError::ResourceAllocation {
                    resource: out_id,
                    reason: "graph output missing from Metal surface map".into(),
                });
            }
        };
        let raw = self.readback_rgba(&out.texture, out.width, out.height);
        let img = RgbaImage::from_raw(out.width, out.height, raw).ok_or_else(|| {
            ExecutionError::Raster(RasterError::ImageEncode(
                "failed to assemble RgbaImage from Metal shared texture".into(),
            ))
        });
        self.release_surfaces(surfaces, scratch_surfaces);
        Ok((img?, report))
    }
}

impl RasterizerBackend for MetalComputeExecutor {
    fn take_warnings(&self) -> Vec<String> {
        // Nodes without a native pass, such as shaders, are drawn by the CPU rasterizer.
        self.cpu_ref.take_warnings()
    }

    fn render_frame(&self, scene: &Scene, config: &FrameConfig) -> Result<RgbaImage, RasterError> {
        self.cpu_ref.check_shader_sources(&scene.nodes)?;
        let started = Instant::now();
        let caps = <Self as RenderExecutor>::capabilities(self);
        let plan = lower_scene_to_plan(
            scene,
            config,
            &LowerOptions {
                max_texture_dimension_2d: caps.max_texture_dimension_2d,
                capabilities: caps.flags,
                msaa_samples: 1,
            },
        )
        .map_err(ExecutionError::from)?;
        let (img, report) = <Self as RenderExecutor>::execute_plan(self, &plan, config)?;
        self.record_execution_stats(&report, false, started.elapsed());
        Ok(img)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            native_scene: true,
            browser_runtime: false,
            gpu_accelerated: true,
            supports_streaming: true,
        }
    }

    fn render_stats(&self) -> BackendRenderStats {
        BackendRenderStats {
            gpu_frames: self.gpu_frames.load(Ordering::Relaxed),
            cpu_fallback_frames: self.cpu_fallback_frames.load(Ordering::Relaxed),
            texture_cache_hits: 0,
            texture_cache_misses: 0,
            video_decode_ns: 0,
            texture_upload_ns: 0,
            gpu_submit_readback_ns: self.gpu_submit_readback_ns.load(Ordering::Relaxed),
            browser_frame_ns: 0,
        }
    }

    fn last_cpu_fallback_reason(&self) -> Option<String> {
        self.last_cpu_fallback_reason
            .lock()
            .ok()
            .and_then(|reason| reason.clone())
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn render_stream(
        &self,
        total: u32,
        scene_fn: &(dyn Fn(u32) -> Result<Scene, RasterError> + Sync),
        config_fn: &(dyn Fn(u32) -> FrameConfig + Sync),
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        for frame in 0..total {
            let scene = scene_fn(frame)?;
            self.cpu_ref.check_shader_sources(&scene.nodes)?;
            let cfg = config_fn(frame);
            if let Some(pb) = sink.try_acquire_hardware_pixel_buffer()? {
                if pb.width() == cfg.width && pb.height() == cfg.height {
                    match pb.pixel_format() {
                        HardwarePixelFormat::Bgra8 => {
                            self.render_scene_into_pixel_buffer(&scene, &cfg, &pb)?;
                        }
                        HardwarePixelFormat::Nv12VideoRange
                        | HardwarePixelFormat::Nv12FullRange
                        | HardwarePixelFormat::P010VideoRange => {
                            self.render_scene_into_biplanar_pixel_buffer(&scene, &cfg, &pb)?;
                        }
                    }
                    sink.consume_hardware_pixel_buffer(frame, pb)?;
                    continue;
                }
            }
            let img = self.render_frame(&scene, &cfg)?;
            sink.consume(frame, &img.into_raw())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_ir::{
        lower_scene_to_plan, ColorMetadata, CpuReferenceExecutor, LowerOptions, RenderGraph,
        ResourceDesc, ResourceLifetime, TextureUsage,
    };
    use crate::scene::{Color, MaskMode, Scene, SceneFilter};
    use rust_motion_media_container::{probe_isobmff_path, Mp4Muxer, Mp4MuxerOptions};
    use rust_motion_media_core::{
        ColorDescription, ContainerMuxer, Rational, TrackConfig, VideoCodecId, VideoEncodeConfig,
        VideoEncoder, VideoTrackConfig,
    };
    use rust_motion_media_hwaccel::HardwareVideoEncoder;

    fn sample_mixed_scene() -> Scene {
        let mut s = Scene::new();
        s.push(SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 128.0,
            h: 96.0,
            fill: Color::rgb(24, 48, 96),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        s.push(SceneNode::Layer {
            opacity: 0.9,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: vec![SceneFilter::Blur { sigma: 2.0 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 20.0,
                y: 16.0,
                w: 56.0,
                h: 40.0,
                fill: Color::rgb(230, 90, 50),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 4.0,
            }],
        });
        s
    }

    #[test]
    fn metal_executor_matches_cpu_reference_for_blur_color_matrix_and_composite() {
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let cpu_backend = TinySkiaBackend::headless();
        let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);

        let scene = sample_mixed_scene();
        let cfg = FrameConfig::new(128, 96, 0, 30.0);
        let caps = <MetalComputeExecutor as RenderExecutor>::capabilities(&metal_exec);
        let plan = lower_scene_to_plan(
            &scene,
            &cfg,
            &LowerOptions {
                max_texture_dimension_2d: caps.max_texture_dimension_2d,
                capabilities: caps.flags,
                msaa_samples: 1,
            },
        )
        .unwrap();

        let (cpu_img, _) = cpu_exec.execute_plan(&plan, &cfg).unwrap();
        let (metal_img, report) = metal_exec.execute_plan(&plan, &cfg).unwrap();
        assert_eq!(metal_img.dimensions(), (128, 96));
        assert!(report.compute_passes >= 2);
        assert!(report.gpu_passes >= 3);

        let max_diff = cpu_img
            .as_raw()
            .iter()
            .zip(metal_img.as_raw().iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        // Native Metal Raster2D analytic AA + compute blur can differ from
        // CPU tiny-skia by up to 2 LSB across rounded-corner edges and blur taps.
        assert!(
            max_diff <= 2,
            "Metal Compute RenderExecutor diverged from CpuReferenceExecutor on scene by {max_diff} LSB"
        );

        // Also explicitly verify RenderGraph with Blur(H+V) + ColorMatrix + Composite against CPU reference.
        let mut graph = RenderGraph::new(64, 48);
        let mk = |id, lt| ResourceDesc {
            id: ResourceId(id),
            label: format!("r{id}"),
            width: 64,
            height: 48,
            format: PixelFormat::Rgba8Unorm,
            color: ColorMetadata::srgb_premultiplied(),
            sample_count: 1,
            usage: TextureUsage::STORAGE
                .union(TextureUsage::SAMPLED)
                .union(TextureUsage::RENDER_TARGET)
                .union(TextureUsage::COPY_SRC)
                .union(TextureUsage::COPY_DST),
            lifetime: lt,
        };
        graph.add_resource(mk(0, ResourceLifetime::Transient));
        graph.add_resource(mk(1, ResourceLifetime::Transient));
        graph.add_resource(mk(2, ResourceLifetime::Transient));
        graph.add_resource(mk(3, ResourceLifetime::Output));
        graph.set_output(ResourceId(3));

        let mut fg = Scene::new();
        fg.push(SceneNode::Rect {
            x: 8.0,
            y: 8.0,
            w: 40.0,
            h: 28.0,
            fill: Color::rgba(220, 110, 60, 210),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(0),
            label: "fg".into(),
            op: PassOp::Raster2D {
                scene: fg,
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: vec![],
            writes: vec![ResourceId(0)],
            order_deps: vec![],
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(1),
            label: "blur_h".into(),
            op: PassOp::Compute {
                kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                workgroups: [8, 6, 1],
                params: vec![2.0],
            },
            reads: vec![ResourceId(0)],
            writes: vec![ResourceId(1)],
            order_deps: vec![crate::render_ir::PassId(0)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(2),
            label: "cm".into(),
            op: PassOp::Compute {
                kernel: KERNEL_COLOR_MATRIX.into(),
                workgroups: [8, 6, 1],
                params: vec![0.8, 0.2, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.1, 0.0, 0.9, 0.0],
            },
            reads: vec![ResourceId(1)],
            writes: vec![ResourceId(2)],
            order_deps: vec![crate::render_ir::PassId(1)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(3),
            label: "bg_and_comp".into(),
            op: PassOp::Raster2D {
                scene: Scene::new(),
                clear: ClearOp::Clear(Color::rgb(15, 25, 45)),
                path_mask: None,
            },
            reads: vec![],
            writes: vec![ResourceId(3)],
            order_deps: vec![],
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(4),
            label: "comp".into(),
            op: PassOp::Composite {
                source: ResourceId(2),
                opacity: 0.85,
                blend_mode: BlendMode::Normal,
                region: None,
            },
            reads: vec![ResourceId(2)],
            writes: vec![ResourceId(3)],
            order_deps: vec![crate::render_ir::PassId(2), crate::render_ir::PassId(3)],
            required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
        });

        let dag_plan = ExecutionPlan::compile(graph).unwrap();
        let dag_cfg = FrameConfig::new(64, 48, 0, 30.0);
        let (dag_cpu, _) = cpu_exec.execute_plan(&dag_plan, &dag_cfg).unwrap();
        let (dag_metal, dag_report) = metal_exec.execute_plan(&dag_plan, &dag_cfg).unwrap();
        assert_eq!(dag_report.compute_passes, 2);
        let dag_diff = dag_cpu
            .as_raw()
            .iter()
            .zip(dag_metal.as_raw().iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        // Native Metal Raster2D analytic AA + compute DAG can differ from
        // CPU tiny-skia by up to 2 LSB across rounded edges and blur taps.
        assert!(
            dag_diff <= 2,
            "Metal Compute DAG diverged from CpuReferenceExecutor by {dag_diff} LSB"
        );
    }

    #[test]
    fn metal_iosurface_zero_copy_encodes_hevc_mp4_without_cpu_readback() {
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let (w, h) = (128u32, 96u32);

        let mut encoder = HardwareVideoEncoder::new(VideoCodecId::Hevc).unwrap();
        encoder
            .configure(&VideoEncodeConfig {
                width: w,
                height: h,
                fps: Rational::new(24, 1),
                codec: VideoCodecId::Hevc,
                crf: 20,
                preset: "fast".into(),
                color: ColorDescription::bt709_limited(),
            })
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let mp4_path = dir.path().join("metal_iosurface_hevc.mp4");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&mp4_path)
            .unwrap();
        let mut muxer = Mp4Muxer::new(
            file,
            &[TrackConfig::Video(VideoTrackConfig {
                width: w,
                height: h,
                timescale: 24,
                fps: Rational::new(24, 1),
                codec: VideoCodecId::Hevc,
                codec_config: Vec::new(),
                color: ColorDescription::bt709_limited(),
            })],
            Mp4MuxerOptions::default(),
        )
        .unwrap();

        let caps = <MetalComputeExecutor as RenderExecutor>::capabilities(&metal_exec);
        for f in 0..8i64 {
            let mut scene = Scene::new();
            scene.push(SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
                fill: Color::rgb(220 - (f * 15) as u8, 40, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            });
            let cfg = FrameConfig::new(w, h, f as u32, 24.0);
            let plan = lower_scene_to_plan(
                &scene,
                &cfg,
                &LowerOptions {
                    max_texture_dimension_2d: caps.max_texture_dimension_2d,
                    capabilities: caps.flags,
                    msaa_samples: 1,
                },
            )
            .unwrap();

            let pb = encoder.acquire_pixel_buffer().unwrap();
            assert!(
                !pb.iosurface_ptr().is_null(),
                "expected IOSurface-backed CVPixelBuffer"
            );
            metal_exec
                .execute_plan_into_pixel_buffer(&plan, &cfg, &pb)
                .unwrap();
            for pkt in encoder.encode_pixel_buffer(&pb, f, 1).unwrap() {
                muxer.write_packet(&pkt).unwrap();
            }
        }
        for pkt in encoder.flush().unwrap() {
            muxer.write_packet(&pkt).unwrap();
        }
        muxer
            .set_video_codec_config(0, encoder.codec_config())
            .unwrap();
        muxer.finish().unwrap();

        let meta = probe_isobmff_path(&mp4_path).unwrap();
        assert_eq!(meta.video_streams.len(), 1);
        assert_eq!(meta.video_streams[0].codec, VideoCodecId::Hevc);

        // Decode with pure-Rust HEVC decoder and verify the red fill encoded cleanly!
        let mut demux = rust_motion_media_container::Mp4Demuxer::open_path(&mp4_path).unwrap();
        let track = demux.video_tracks()[0].clone();
        assert_eq!(track.samples.len(), 8);
        let mut hevc = rust_motion_hevc::Decoder::with_threads(1);
        hevc.configure_hvcc(&track.codec_config).unwrap();
        let mut buf = Vec::new();
        let mut pics = Vec::new();
        for i in 0..track.samples.len() {
            let s = demux.read_sample(0, i, &mut buf).unwrap();
            pics.extend(hevc.decode(&buf, s.pts).unwrap());
        }
        pics.extend(hevc.flush());
        assert_eq!(pics.len(), 8);
        // Verify picture 0 has red luma/chroma (Y > 50, U < 120, V > 150) proving BGRA channel order!
        let p0 = &pics[0];
        let u_center = p0.u.get((24 * p0.uv_stride) + 32);
        let v_center = p0.v.get((24 * p0.uv_stride) + 32);
        assert!(
            v_center > 155 && u_center < 120,
            "expected red frame chroma (V>155, U<120) after Metal->IOSurface->HEVC encode, got U={u_center} V={v_center}"
        );
    }

    #[test]
    #[ignore = "1080p60 Metal zero-copy benchmark; run via cargo test --release --features metal -- --ignored --nocapture"]
    fn metal_iosurface_zero_copy_1080p60_benchmark() {
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let (w, h, frames) = (1920u32, 1080u32, 60usize);

        // Build a pure GPU compute ExecutionPlan (Clear + 2x Blur + ColorMatrix) on 1080p!
        let mut graph = RenderGraph::new(w, h);
        let make_desc = |id, label: &str| ResourceDesc {
            id: ResourceId(id),
            label: label.into(),
            width: w,
            height: h,
            format: PixelFormat::Rgba8Unorm,
            color: ColorMetadata::srgb_premultiplied(),
            sample_count: 1,
            usage: TextureUsage::STORAGE
                .union(TextureUsage::SAMPLED)
                .union(TextureUsage::RENDER_TARGET)
                .union(TextureUsage::COPY_SRC)
                .union(TextureUsage::COPY_DST),
            lifetime: if id == 3 {
                ResourceLifetime::Output
            } else {
                ResourceLifetime::Transient
            },
        };
        graph.add_resource(make_desc(0, "src"));
        graph.add_resource(make_desc(1, "blur_h"));
        graph.add_resource(make_desc(2, "blur_v"));
        graph.add_resource(make_desc(3, "graded"));
        graph.set_output(ResourceId(3));

        let mut base = Scene::new();
        base.push(SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
            fill: Color::rgb(40, 120, 220),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(0),
            label: "fill".into(),
            op: PassOp::Raster2D {
                scene: base,
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: vec![],
            writes: vec![ResourceId(0)],
            order_deps: vec![],
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(1),
            label: "blur_h".into(),
            op: PassOp::Compute {
                kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                params: vec![3.0],
            },
            reads: vec![ResourceId(0)],
            writes: vec![ResourceId(1)],
            order_deps: vec![crate::render_ir::PassId(0)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(2),
            label: "blur_v".into(),
            op: PassOp::Compute {
                kernel: KERNEL_SEPARABLE_BOX_BLUR_V.into(),
                workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                params: vec![3.0],
            },
            reads: vec![ResourceId(1)],
            writes: vec![ResourceId(2)],
            order_deps: vec![crate::render_ir::PassId(1)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(3),
            label: "cm".into(),
            op: PassOp::Compute {
                kernel: KERNEL_COLOR_MATRIX.into(),
                workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                params: vec![1.1, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.9, 0.0],
            },
            reads: vec![ResourceId(2)],
            writes: vec![ResourceId(3)],
            order_deps: vec![crate::render_ir::PassId(2)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        let plan = ExecutionPlan::compile(graph).unwrap();
        let cfg = FrameConfig::new(w, h, 0, 60.0);

        let mut enc = HardwareVideoEncoder::new(VideoCodecId::Hevc).unwrap();
        enc.configure(&VideoEncodeConfig {
            width: w,
            height: h,
            fps: Rational::new(60, 1),
            codec: VideoCodecId::Hevc,
            crf: 22,
            preset: "fast".into(),
            color: ColorDescription::bt709_limited(),
        })
        .unwrap();

        let started = std::time::Instant::now();
        let mut bytes = 0usize;
        for f in 0..frames {
            let pb = enc.acquire_pixel_buffer().unwrap();
            metal_exec
                .execute_plan_into_pixel_buffer(&plan, &cfg, &pb)
                .unwrap();
            for pkt in enc.encode_pixel_buffer(&pb, f as i64, 1).unwrap() {
                bytes += pkt.data.len();
            }
        }
        for pkt in enc.flush().unwrap() {
            bytes += pkt.data.len();
        }
        let secs = started.elapsed().as_secs_f64();
        eprintln!(
            "BENCH Metal ({}) 1080p60 compute+IOSurface->HEVC: {:.1} fps ({secs:.3}s, {} KiB)",
            metal_exec.device_name(),
            frames as f64 / secs,
            bytes / 1024
        );
    }

    #[test]
    #[ignore = "1080p60/4K60 Metal stage breakdown benchmark; run via cargo test --release --features metal -- --ignored --nocapture"]
    fn metal_zero_copy_stage_breakdown_benchmark() {
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let frames = 120usize;
        for (label, w, h, codec) in [
            ("1080p-HEVC", 1920u32, 1080u32, VideoCodecId::Hevc),
            ("1080p-H264", 1920u32, 1080u32, VideoCodecId::H264),
            ("4K-HEVC", 3840u32, 2160u32, VideoCodecId::Hevc),
        ] {
            let mut graph = RenderGraph::new(w, h);
            let make_desc = |id, lbl: &str| ResourceDesc {
                id: ResourceId(id),
                label: lbl.into(),
                width: w,
                height: h,
                format: PixelFormat::Rgba8Unorm,
                color: ColorMetadata::srgb_premultiplied(),
                sample_count: 1,
                usage: TextureUsage::STORAGE
                    .union(TextureUsage::SAMPLED)
                    .union(TextureUsage::RENDER_TARGET)
                    .union(TextureUsage::COPY_SRC)
                    .union(TextureUsage::COPY_DST),
                lifetime: if id == 3 {
                    ResourceLifetime::Output
                } else {
                    ResourceLifetime::Transient
                },
            };
            graph.add_resource(make_desc(0, "src"));
            graph.add_resource(make_desc(1, "blur_h"));
            graph.add_resource(make_desc(2, "blur_v"));
            graph.add_resource(make_desc(3, "graded"));
            graph.set_output(ResourceId(3));

            let mut base = Scene::new();
            for i in 0..40u32 {
                let fx = (i % 8) as f32 * (w as f32 / 8.0);
                let fy = (i / 8) as f32 * (h as f32 / 5.0);
                base.push(SceneNode::Rect {
                    x: fx,
                    y: fy,
                    w: w as f32 * 0.35,
                    h: h as f32 * 0.35,
                    fill: Color::rgba((i * 37) as u8, (i * 73) as u8, 220, 140),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 16.0,
                });
            }
            graph.add_pass(crate::render_ir::PassNode {
                id: crate::render_ir::PassId(0),
                label: "fill".into(),
                op: PassOp::Raster2D {
                    scene: base,
                    clear: ClearOp::Clear(Color::rgb(12, 18, 32)),
                    path_mask: None,
                },
                reads: vec![],
                writes: vec![ResourceId(0)],
                order_deps: vec![],
                required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
            });
            graph.add_pass(crate::render_ir::PassNode {
                id: crate::render_ir::PassId(1),
                label: "blur_h".into(),
                op: PassOp::Compute {
                    kernel: KERNEL_SEPARABLE_BOX_BLUR_H.into(),
                    workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                    params: vec![12.0],
                },
                reads: vec![ResourceId(0)],
                writes: vec![ResourceId(1)],
                order_deps: vec![crate::render_ir::PassId(0)],
                required_capabilities: CapabilityFlags::COMPUTE_PASS,
            });
            graph.add_pass(crate::render_ir::PassNode {
                id: crate::render_ir::PassId(2),
                label: "blur_v".into(),
                op: PassOp::Compute {
                    kernel: KERNEL_SEPARABLE_BOX_BLUR_V.into(),
                    workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                    params: vec![12.0],
                },
                reads: vec![ResourceId(1)],
                writes: vec![ResourceId(2)],
                order_deps: vec![crate::render_ir::PassId(1)],
                required_capabilities: CapabilityFlags::COMPUTE_PASS,
            });
            graph.add_pass(crate::render_ir::PassNode {
                id: crate::render_ir::PassId(3),
                label: "cm".into(),
                op: PassOp::Compute {
                    kernel: KERNEL_COLOR_MATRIX.into(),
                    workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                    params: vec![1.1, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.9, 0.0],
                },
                reads: vec![ResourceId(2)],
                writes: vec![ResourceId(3)],
                order_deps: vec![crate::render_ir::PassId(2)],
                required_capabilities: CapabilityFlags::COMPUTE_PASS,
            });
            let plan = ExecutionPlan::compile(graph).unwrap();
            let cfg = FrameConfig::new(w, h, 0, 60.0);

            // 1. BGRA8 sync
            let mut enc = HardwareVideoEncoder::new(codec).unwrap();
            enc.configure(&VideoEncodeConfig {
                width: w,
                height: h,
                fps: Rational::new(60, 1),
                codec,
                crf: 22,
                preset: "fast".into(),
                color: ColorDescription::bt709_limited(),
            })
            .unwrap();
            let mut bgra_render_s = 0.0;
            let mut bgra_encode_s = 0.0;
            let t0 = Instant::now();
            for f in 0..frames {
                let pb = enc.acquire_pixel_buffer().unwrap();
                let tr = Instant::now();
                metal_exec
                    .execute_plan_into_pixel_buffer(&plan, &cfg, &pb)
                    .unwrap();
                bgra_render_s += tr.elapsed().as_secs_f64();
                let te = Instant::now();
                let _ = enc.encode_pixel_buffer(&pb, f as i64, 1).unwrap();
                bgra_encode_s += te.elapsed().as_secs_f64();
            }
            let _ = enc.flush().unwrap();
            let bgra_total_s = t0.elapsed().as_secs_f64();

            // 2. NV12 pooled sync
            let mut enc2 = HardwareVideoEncoder::new(codec).unwrap();
            enc2.configure(&VideoEncodeConfig {
                width: w,
                height: h,
                fps: Rational::new(60, 1),
                codec,
                crf: 22,
                preset: "fast".into(),
                color: ColorDescription::bt709_limited(),
            })
            .unwrap();
            let mut nv12_render_s = 0.0;
            let mut nv12_encode_s = 0.0;
            let t1 = Instant::now();
            for f in 0..frames {
                let pb = enc2.acquire_nv12_pixel_buffer(false).unwrap();
                let tr = Instant::now();
                metal_exec
                    .execute_plan_into_biplanar_pixel_buffer(&plan, &cfg, &pb)
                    .unwrap();
                nv12_render_s += tr.elapsed().as_secs_f64();
                let te = Instant::now();
                let _ = enc2.encode_pixel_buffer(&pb, f as i64, 1).unwrap();
                nv12_encode_s += te.elapsed().as_secs_f64();
            }
            let _ = enc2.flush().unwrap();
            let nv12_total_s = t1.elapsed().as_secs_f64();

            eprintln!(
                "STAGE {label} BGRA8: {:.1} fps (total={bgra_total_s:.3}s, render={:.2}ms/f, vt_submit={:.2}ms/f, flush={:.3}s)",
                frames as f64 / bgra_total_s,
                bgra_render_s * 1000.0 / frames as f64,
                bgra_encode_s * 1000.0 / frames as f64,
                bgra_total_s - bgra_render_s - bgra_encode_s
            );
            eprintln!(
                "STAGE {label} NV12 : {:.1} fps (total={nv12_total_s:.3}s, render={:.2}ms/f, vt_submit={:.2}ms/f, flush={:.3}s)",
                frames as f64 / nv12_total_s,
                nv12_render_s * 1000.0 / frames as f64,
                nv12_encode_s * 1000.0 / frames as f64,
                nv12_total_s - nv12_render_s - nv12_encode_s
            );
        }
    }

    fn write_test_wav_sine(path: &std::path::Path, sample_rate: u32, duration_secs: f32) {
        let num_samples = (sample_rate as f32 * duration_secs) as u32;
        let channels: u16 = 2;
        let bits_per_sample: u16 = 16;
        let data_size = num_samples * u32::from(channels) * u32::from(bits_per_sample / 8);
        let riff_size = 36 + data_size;
        let mut buf = Vec::with_capacity((44 + data_size) as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        let block_align = channels * (bits_per_sample / 8);
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = (t * 440.0 * std::f32::consts::TAU).sin() * 0.25;
            let pcm = (sample * i16::MAX as f32) as i16;
            buf.extend_from_slice(&pcm.to_le_bytes());
            buf.extend_from_slice(&pcm.to_le_bytes());
        }
        std::fs::write(path, buf).unwrap();
    }

    #[test]
    fn metal_backend_streams_zero_copy_av_mp4_via_render_to_video() {
        use crate::render::{render_to_video, EncoderBackend, HwAccel, PipeConfig, VideoCodec};
        use crate::scene::AudioTrack;
        use rust_motion_media_container::Mp4Demuxer;
        use rust_motion_media_core::AudioCodecId;

        let temp_dir = tempfile::tempdir().unwrap();
        let wav_path = temp_dir.path().join("tone.wav");
        let mp4_path = temp_dir.path().join("metal_zero_copy_av.mp4");
        write_test_wav_sine(&wav_path, 48_000, 1.0);

        let metal_exec = MetalComputeExecutor::new().unwrap();
        let mut audio_track = AudioTrack::new(wav_path.to_string_lossy().into_owned());
        audio_track.volume = 0.8;
        audio_track.duration = Some(1.0);
        let cfg = PipeConfig::new(320, 240, 30.0, 15, &mp4_path)
            .with_codec(VideoCodec::H265)
            .with_hw_accel(HwAccel::VideoToolbox)
            .with_encoder_backend(EncoderBackend::Native)
            .with_audio_tracks(vec![audio_track]);

        render_to_video(&metal_exec, &cfg, |frame| {
            let mut s = Scene::new();
            s.push(SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 240.0,
                fill: Color::rgb(16, 32, 64),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            });
            s.push(SceneNode::Layer {
                opacity: 0.9,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![SceneFilter::Blur { sigma: 2.0 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 20.0 + (frame as f32) * 8.0,
                    y: 40.0,
                    w: 80.0,
                    h: 60.0,
                    fill: Color::rgb(240, 120, 40),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 8.0,
                }],
            });
            s
        })
        .unwrap();

        assert_eq!(metal_exec.zero_copy_frames(), 15);
        let stats = metal_exec.render_stats();
        assert_eq!(stats.gpu_frames, 15);
        assert!(stats.gpu_submit_readback_ns > 0);

        let probe = probe_isobmff_path(&mp4_path).unwrap();
        let video = probe
            .video_streams
            .first()
            .expect("missing HEVC video stream");
        assert_eq!(video.width, 320);
        assert_eq!(video.height, 240);
        assert_eq!(video.codec, VideoCodecId::Hevc);

        let audio = probe
            .audio_streams
            .first()
            .expect("missing AAC audio stream");
        assert_eq!(audio.codec, AudioCodecId::Aac);
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.channels, 2);
        assert!(audio.duration_secs.unwrap_or(0.0) > 0.4);

        let demux = Mp4Demuxer::open(std::fs::File::open(&mp4_path).unwrap()).unwrap();
        assert_eq!(demux.video_tracks()[0].samples.len(), 15);
    }

    #[test]
    fn metal_backend_falls_back_cleanly_for_scaled_and_pure_rust_h264() {
        use crate::render::{render_to_video, EncoderBackend, HwAccel, PipeConfig, VideoCodec};
        use rust_motion_media_container::Mp4Demuxer;

        let temp_dir = tempfile::tempdir().unwrap();
        let mp4_path = temp_dir.path().join("metal_scaled_h264.mp4");
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let cfg = PipeConfig::new(320, 240, 30.0, 5, &mp4_path)
            .with_scale(0.5)
            .with_codec(VideoCodec::H264)
            .with_hw_accel(HwAccel::Disabled)
            .with_encoder_backend(EncoderBackend::Native);

        render_to_video(&metal_exec, &cfg, |_| sample_mixed_scene()).unwrap();

        assert_eq!(metal_exec.zero_copy_frames(), 0);
        assert_eq!(metal_exec.render_stats().gpu_frames, 5);

        let probe = probe_isobmff_path(&mp4_path).unwrap();
        let video = probe
            .video_streams
            .first()
            .expect("missing H.264 video stream");
        assert_eq!(video.width, 160);
        assert_eq!(video.height, 120);
        assert_eq!(video.codec, VideoCodecId::H264);

        let demux = Mp4Demuxer::open(std::fs::File::open(&mp4_path).unwrap()).unwrap();
        assert_eq!(demux.video_tracks()[0].samples.len(), 5);
    }

    #[test]
    fn metal_nv12_zero_copy_encodes_and_decodes_valid_h264_mp4() {
        use rust_motion_media_core::{
            ColorDescription, Rational, VideoCodecId, VideoEncodeConfig, VideoEncoder,
        };
        use rust_motion_media_hwaccel::{HardwareVideoDecoder, HardwareVideoEncoder};

        let metal_exec = MetalComputeExecutor::new().unwrap();
        let (w, h) = (1280u32, 720u32);
        let mut enc = HardwareVideoEncoder::new(VideoCodecId::H264).unwrap();
        let cfg = VideoEncodeConfig {
            width: w,
            height: h,
            fps: Rational::new(30, 1),
            codec: VideoCodecId::H264,
            crf: 18,
            preset: "medium".into(),
            color: ColorDescription::bt709_limited(),
        };
        enc.configure(&cfg).unwrap();

        let pb = HardwarePixelBuffer::new_nv12(w, h, false).unwrap();
        assert_eq!(pb.pixel_format(), HardwarePixelFormat::Nv12VideoRange);
        let odd_err = HardwarePixelBuffer::new_nv12(321, 240, false);
        assert!(odd_err.is_err(), "odd NV12 dimensions must be rejected");

        let mut packets = Vec::new();
        for frame in 0..4u32 {
            let mut s = Scene::new();
            s.push(SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
                fill: Color::rgb(20, 180, 90),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            });
            metal_exec
                .render_scene_into_biplanar_pixel_buffer(
                    &s,
                    &FrameConfig::new(w, h, frame, 30.0),
                    &pb,
                )
                .unwrap();
            packets.extend(enc.encode_pixel_buffer(&pb, frame as i64, 1).unwrap());
        }
        packets.extend(enc.flush().unwrap());
        assert_eq!(packets.len(), 4);
        assert_eq!(metal_exec.zero_copy_frames(), 4);

        let codec_cfg = enc.codec_config();
        let mut dec = HardwareVideoDecoder::new(VideoCodecId::H264, w, h, 30, &codec_cfg).unwrap();
        let mut decoded = Vec::new();
        for pkt in &packets {
            decoded.extend(dec.decode(&pkt.data, pkt.pts, pkt.dts, 1).unwrap());
        }
        decoded.extend(dec.flush().unwrap());
        assert_eq!(decoded.len(), 4);
        let center_idx = ((h as usize / 2) * w as usize + (w as usize / 2)) * 4;
        let px = &decoded[0].rgba[center_idx..center_idx + 3];
        assert!(
            px[0].abs_diff(20) <= 20 && px[1].abs_diff(180) <= 20 && px[2].abs_diff(90) <= 20,
            "decoded NV12 H.264 color drifted too far: got {px:?}"
        );
    }

    #[test]
    fn metal_p010_zero_copy_encodes_valid_hevc_packets() {
        use rust_motion_media_core::{
            ColorDescription, Rational, VideoCodecId, VideoEncodeConfig, VideoEncoder,
        };
        use rust_motion_media_hwaccel::HardwareVideoEncoder;

        let metal_exec = MetalComputeExecutor::new().unwrap();
        let (w, h) = (320u32, 240u32);
        let mut enc = HardwareVideoEncoder::new(VideoCodecId::Hevc).unwrap();
        let cfg = VideoEncodeConfig {
            width: w,
            height: h,
            fps: Rational::new(30, 1),
            codec: VideoCodecId::Hevc,
            crf: 18,
            preset: "medium".into(),
            color: ColorDescription::bt709_limited(),
        };
        enc.configure(&cfg).unwrap();

        let pb = HardwarePixelBuffer::new_p010(w, h).unwrap();
        assert_eq!(pb.pixel_format(), HardwarePixelFormat::P010VideoRange);

        let mut packets = Vec::new();
        for frame in 0..3u32 {
            let mut s = Scene::new();
            s.push(SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
                fill: Color::rgb(220, 80, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            });
            metal_exec
                .render_scene_into_biplanar_pixel_buffer(
                    &s,
                    &FrameConfig::new(w, h, frame, 30.0),
                    &pb,
                )
                .unwrap();
            packets.extend(enc.encode_pixel_buffer(&pb, frame as i64, 1).unwrap());
        }
        packets.extend(enc.flush().unwrap());
        assert_eq!(packets.len(), 3);
        assert_eq!(metal_exec.zero_copy_frames(), 3);
        assert_eq!(metal_exec.native_raster2d_passes(), 3);
        assert_eq!(metal_exec.cpu_raster2d_passes(), 0);
    }

    #[test]
    fn metal_raster2d_clamps_opacity_where_the_cpu_does() {
        let metal = MetalComputeExecutor::new().unwrap();
        let cpu = TinySkiaBackend::headless();
        let cfg = FrameConfig::new(64, 64, 0, 30.0);
        let rect = || SceneNode::Rect {
            x: 8.0,
            y: 8.0,
            w: 32.0,
            h: 32.0,
            fill: Color::rgba(30, 220, 90, 180),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        };
        let group = |opacity, child| SceneNode::Group {
            transform: Transform2D::default(),
            opacity,
            children: vec![child],
        };
        let layer = |opacity, child| SceneNode::Layer {
            opacity,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![child],
        };
        for (name, node) in [
            ("group above one", group(2.0, group(0.5, rect()))),
            ("layer above one", group(0.5, layer(2.0, rect()))),
        ] {
            let scene = Scene { nodes: vec![node] };
            let actual = metal.render_frame(&scene, &cfg).unwrap();
            let expected = cpu.render_frame(&scene, &cfg).unwrap();
            let interior = (actual.get_pixel(24, 24), expected.get_pixel(24, 24));
            assert!(
                (0..4).all(|i| interior.0[i].abs_diff(interior.1[i]) <= 2),
                "{name}: metal={:?} cpu={:?}",
                interior.0,
                interior.1
            );
        }
        assert_eq!(metal.cpu_raster2d_passes(), 0);
    }

    #[test]
    fn metal_native_raster2d_matches_cpu_reference() {
        use crate::scene::GradientStop;

        let metal_exec = MetalComputeExecutor::new().unwrap();
        let cpu = TinySkiaBackend::headless();
        let (w, h) = (192u32, 128u32);
        let cfg = FrameConfig::new(w, h, 0, 30.0);

        let scene = Scene {
            nodes: vec![
                SceneNode::LinearGradient {
                    x: 0.0,
                    y: 0.0,
                    w: w as f32,
                    h: h as f32,
                    angle_deg: 45.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgb(18, 28, 56),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgb(42, 130, 180),
                        },
                    ],
                },
                SceneNode::Rect {
                    x: 12.0,
                    y: 12.0,
                    w: 64.0,
                    h: 48.0,
                    fill: Color::rgba(235, 95, 45, 220),
                    stroke: Some(Color::rgb(255, 255, 255)),
                    stroke_width: 3.0,
                    corner_radius: 10.0,
                },
                SceneNode::Circle {
                    cx: 132.0,
                    cy: 64.0,
                    r: 32.0,
                    fill: Color::rgba(60, 210, 140, 200),
                    stroke: Some(Color::rgb(20, 40, 60)),
                    stroke_width: 4.0,
                },
                SceneNode::RadialGradient {
                    cx: 60.0,
                    cy: 92.0,
                    r: 28.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgba(255, 240, 160, 230),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgba(255, 120, 40, 0),
                        },
                    ],
                },
                SceneNode::Group {
                    transform: Transform2D::translate(10.0, 6.0),
                    opacity: 0.75,
                    children: vec![SceneNode::Rect {
                        x: 100.0,
                        y: 12.0,
                        w: 36.0,
                        h: 22.0,
                        fill: Color::rgb(240, 200, 60),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 4.0,
                    }],
                },
                SceneNode::Layer {
                    opacity: 0.6,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: Vec::new(),
                    shadow: None,
                    children: vec![SceneNode::Rect {
                        x: 146.0,
                        y: 86.0,
                        w: 30.0,
                        h: 26.0,
                        fill: Color::rgb(210, 70, 190),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    }],
                },
            ],
        };

        let metal_img = metal_exec.render_frame(&scene, &cfg).unwrap();
        let cpu_img = cpu.render_frame(&scene, &cfg).unwrap();
        assert_eq!(metal_exec.native_raster2d_passes(), 1);
        assert_eq!(metal_exec.cpu_raster2d_passes(), 0);

        let mut max_diff = 0u8;
        let mut diff_over_8 = 0usize;
        for (m, c) in metal_img.pixels().zip(cpu_img.pixels()) {
            let d = (0..4).map(|i| m[i].abs_diff(c[i])).max().unwrap();
            if d > max_diff {
                max_diff = d;
            }
            if d > 8 {
                diff_over_8 += 1;
            }
        }
        let total = (w as usize) * (h as usize);
        let pct = (diff_over_8 as f64) * 100.0 / (total as f64);
        assert!(
            pct < 2.0,
            "native Metal Raster2D differs >8 on {diff_over_8}/{total} ({pct:.2}%) pixels (max_diff={max_diff})"
        );
        // Flat interior of transformed rect must match closely.
        let interior = metal_img.get_pixel(120, 26);
        let interior_cpu = cpu_img.get_pixel(120, 26);
        assert!(
            (0..4).all(|i| interior[i].abs_diff(interior_cpu[i]) <= 2),
            "interior mismatch: metal={interior:?} cpu={interior_cpu:?}"
        );
    }

    #[test]
    fn metal_lut3d_matches_cpu_reference() {
        use crate::lut3d::Lut3d;
        use crate::render_ir::encode_lut3d_params;

        let metal_exec = MetalComputeExecutor::new().unwrap();
        let cpu_backend = TinySkiaBackend::headless();
        let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);
        let (w, h) = (64u32, 48u32);

        let size = 4usize;
        let mut data = Vec::with_capacity(size * size * size);
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    let rf = r as f32 / (size - 1) as f32;
                    let gf = g as f32 / (size - 1) as f32;
                    let bf = b as f32 / (size - 1) as f32;
                    data.push([(rf * 0.8 + 0.1).min(1.0), gf * 0.9, (bf * 1.1).min(1.0)]);
                }
            }
        }
        let lut = Lut3d {
            size,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            data,
            title: None,
        };
        let params = encode_lut3d_params(&lut, 0.85, true);

        let mut graph = RenderGraph::new(w, h);
        let mk = |id, lt| ResourceDesc {
            id: ResourceId(id),
            label: format!("lut_r{id}"),
            width: w,
            height: h,
            format: PixelFormat::Rgba8Unorm,
            color: ColorMetadata::srgb_premultiplied(),
            sample_count: 1,
            usage: TextureUsage::STORAGE
                .union(TextureUsage::SAMPLED)
                .union(TextureUsage::RENDER_TARGET)
                .union(TextureUsage::COPY_SRC)
                .union(TextureUsage::COPY_DST),
            lifetime: lt,
        };
        graph.add_resource(mk(0, ResourceLifetime::Transient));
        graph.add_resource(mk(1, ResourceLifetime::Output));
        graph.set_output(ResourceId(1));

        let mut scene = Scene::new();
        scene.push(SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
            fill: Color::rgb(64, 140, 210),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        scene.push(SceneNode::Rect {
            x: 12.0,
            y: 8.0,
            w: 36.0,
            h: 28.0,
            fill: Color::rgba(220, 90, 50, 200),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(0),
            label: "src".into(),
            op: PassOp::Raster2D {
                scene,
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: vec![],
            writes: vec![ResourceId(0)],
            order_deps: vec![],
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(crate::render_ir::PassNode {
            id: crate::render_ir::PassId(1),
            label: "lut3d".into(),
            op: PassOp::Compute {
                kernel: KERNEL_LUT_3D.into(),
                workgroups: [w.div_ceil(8), h.div_ceil(8), 1],
                params,
            },
            reads: vec![ResourceId(0)],
            writes: vec![ResourceId(1)],
            order_deps: vec![crate::render_ir::PassId(0)],
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });

        let plan = ExecutionPlan::compile(graph).unwrap();
        let cfg = FrameConfig::new(w, h, 0, 30.0);
        let (cpu_img, _) = cpu_exec.execute_plan(&plan, &cfg).unwrap();
        let (metal_img, report) = metal_exec.execute_plan(&plan, &cfg).unwrap();
        assert_eq!(report.compute_passes, 1);
        let max_diff = cpu_img
            .as_raw()
            .iter()
            .zip(metal_img.as_raw().iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 1,
            "Metal cs_lut_3d diverged from CpuReferenceExecutor by {max_diff} LSB"
        );
    }

    /// Every effect the lowering can turn into compute passes must render on Metal
    /// and match the CPU reference, whether Metal runs it natively or through a
    /// CPU island.
    #[test]
    fn metal_renders_every_lowered_effect_like_the_cpu_reference() {
        use crate::motion_blur::TemporalFilterKernel;
        use crate::scene::{
            BlendMode, ClipRegion, SceneNode, SceneShadow, TrackMatteMode, Transform2D,
        };
        use crate::vfx::{DisplacementChannel, DisplacementWrap, GlowBlendMode};
        use rust_motion_doc::{FillRule, Knot, Path, PathOp, Subpath};

        let rect = |x, y, w, h, fill| SceneNode::Rect {
            x,
            y,
            w,
            h,
            fill,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        };
        let backdrop = rect(0.0, 0.0, 64.0, 48.0, Color::rgb(30, 40, 60));
        let subject = vec![
            rect(10.0, 8.0, 28.0, 24.0, Color::rgb(235, 90, 60)),
            rect(26.0, 18.0, 26.0, 22.0, Color::rgba(40, 200, 140, 180)),
        ];
        let layer = |filters: Vec<SceneFilter>,
                     clip: Option<ClipRegion>,
                     mask: Option<Vec<SceneNode>>,
                     mask_mode: MaskMode,
                     shadow: Option<SceneShadow>| SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip,
            mask,
            mask_mode,
            filters,
            shadow,
            children: subject.clone(),
        };

        let filters: Vec<(&str, SceneFilter)> = vec![
            ("blur", SceneFilter::Blur { sigma: 2.0 }),
            ("box_blur_small", SceneFilter::BoxBlur { radius: 3.0 }),
            ("box_blur_large", SceneFilter::BoxBlur { radius: 8.0 }),
            (
                "chromatic_aberration",
                SceneFilter::ChromaticAberration {
                    offset_x: 3.0,
                    offset_y: 1.0,
                    angle_rad: 0.4,
                },
            ),
            ("twirl", SceneFilter::Twirl { angle: 90.0 }),
            ("pinch", SceneFilter::Pinch { amount: 40.0 }),
            ("spherize", SceneFilter::Spherize { amount: 60.0 }),
            (
                "ripple",
                SceneFilter::Ripple {
                    amount: 60.0,
                    size: 8.0,
                },
            ),
            (
                "surface_blur",
                SceneFilter::SurfaceBlur {
                    radius: 3.0,
                    threshold: 20.0,
                },
            ),
            (
                "unsharp_mask",
                SceneFilter::UnsharpMask {
                    amount: 80.0,
                    radius: 2.0,
                    threshold: 0.0,
                },
            ),
            ("high_pass", SceneFilter::HighPass { radius: 2.0 }),
            (
                "smart_sharpen",
                SceneFilter::SmartSharpen {
                    amount: 80.0,
                    radius: 2.0,
                    reduce_noise: 10.0,
                },
            ),
            (
                "radial_blur",
                SceneFilter::RadialBlur {
                    amount: 20.0,
                    spin: true,
                    center_x: 0.5,
                    center_y: 0.5,
                },
            ),
            (
                "directional_motion_blur",
                SceneFilter::DirectionalMotionBlur {
                    angle_deg: 25.0,
                    length: 8.0,
                    samples: 8,
                    kernel: TemporalFilterKernel::Box,
                },
            ),
            (
                "camera_motion_blur",
                SceneFilter::CameraMotionBlur {
                    shutter_angle: 180.0,
                    samples: 8,
                    shutter_phase: -90.0,
                    angle_deg: Some(10.0),
                    kernel: TemporalFilterKernel::Triangle,
                },
            ),
            (
                "lens_correction",
                SceneFilter::LensCorrection {
                    distortion: [0.18, -0.05, 0.0, 0.02],
                    vignette: [-0.25, -0.1, 0.0],
                    tca: [0.02, -0.02],
                    center: [0.5, 0.5],
                },
            ),
            (
                "displacement_map",
                SceneFilter::DisplacementMap {
                    channel_x: DisplacementChannel::Red,
                    channel_y: DisplacementChannel::Green,
                    max_horizontal: 6.0,
                    max_vertical: 4.0,
                    wrap_mode: DisplacementWrap::Clamp,
                    map_source: None,
                    map_width: 0,
                    map_height: 0,
                },
            ),
            (
                "optical_glow",
                SceneFilter::OpticalGlow {
                    threshold: 0.4,
                    radius: 3.0,
                    intensity: 0.9,
                    anamorphic_ratio: 1.5,
                    tint: None,
                    blend_mode: GlowBlendMode::Add,
                },
            ),
            (
                "film_emulation",
                SceneFilter::FilmEmulation {
                    grain_amount: 35.0,
                    grain_size: 30.0,
                    grain_roughness: 50.0,
                    grain_seed: 42,
                    halation_intensity: 0.8,
                    halation_threshold: 0.6,
                    halation_radius: 4.0,
                    halation_color: [255, 90, 40, 255],
                },
            ),
        ];

        let circle_mask = vec![SceneNode::Circle {
            cx: 30.0,
            cy: 22.0,
            r: 14.0,
            fill: Color::WHITE,
            stroke: None,
            stroke_width: 0.0,
        }];
        let mut cases: Vec<(&str, SceneNode)> = filters
            .into_iter()
            .map(|(name, filter)| {
                let node = layer(vec![filter], None, None, MaskMode::Alpha, None);
                (name, node)
            })
            .collect();
        cases.push((
            "drop_shadow",
            layer(
                vec![],
                None,
                None,
                MaskMode::Alpha,
                Some(SceneShadow {
                    offset_x: 4.0,
                    offset_y: 5.0,
                    blur_sigma: 2.0,
                    color: Color::rgba(0, 0, 0, 180),
                }),
            ),
        ));
        cases.push((
            "layer_mask",
            layer(
                vec![],
                None,
                Some(circle_mask.clone()),
                MaskMode::Alpha,
                None,
            ),
        ));
        cases.push((
            "layer_mask_inverted",
            layer(
                vec![],
                None,
                Some(circle_mask.clone()),
                MaskMode::AlphaInverted,
                None,
            ),
        ));
        cases.push((
            "layer_clip",
            layer(
                vec![],
                Some(ClipRegion::Rect {
                    x: 8.0,
                    y: 6.0,
                    w: 36.0,
                    h: 28.0,
                    corner_radius: 8.0,
                }),
                None,
                MaskMode::Alpha,
                None,
            ),
        ));
        // A natively supported blur combined with a clip or mask still needs the
        // mask kernel.
        cases.push((
            "blurred_layer_clip",
            layer(
                vec![SceneFilter::Blur { sigma: 2.0 }],
                Some(ClipRegion::Rect {
                    x: 8.0,
                    y: 6.0,
                    w: 36.0,
                    h: 28.0,
                    corner_radius: 8.0,
                }),
                None,
                MaskMode::Alpha,
                None,
            ),
        ));
        cases.push((
            "blurred_layer_mask",
            layer(
                vec![SceneFilter::Blur { sigma: 2.0 }],
                None,
                Some(circle_mask.clone()),
                MaskMode::Alpha,
                None,
            ),
        ));
        cases.push((
            "track_matte",
            SceneNode::TrackMatte {
                target: Box::new(SceneNode::Group {
                    transform: Transform2D::default(),
                    opacity: 1.0,
                    children: subject.clone(),
                }),
                matte: Box::new(circle_mask[0].clone()),
                mode: TrackMatteMode::Alpha,
            },
        ));
        cases.push((
            "inverted_vector_shape",
            SceneNode::VectorShape {
                path: Path {
                    subpaths: vec![Subpath {
                        closed: true,
                        op: PathOp::Combine,
                        knots: vec![
                            Knot::corner(16.0, 10.0),
                            Knot::corner(48.0, 10.0),
                            Knot::corner(48.0, 38.0),
                            Knot::corner(16.0, 38.0),
                        ],
                    }],
                    fill_rule: FillRule::NonZero,
                    inverted: true,
                },
                fill: Some(Color::rgb(235, 130, 50)),
                stroke_color: Some(Color::WHITE),
                stroke_width: 2.0,
                opacity: 0.85,
            },
        ));

        let metal = MetalComputeExecutor::new().expect("Metal device required on macOS");
        let cpu = TinySkiaBackend::headless();
        let cfg = FrameConfig::new(64, 48, 0, 30.0);
        let mut failures = Vec::new();
        for (name, node) in cases {
            let scene = Scene {
                nodes: vec![backdrop.clone(), node],
            };
            let expected = cpu.render_frame(&scene, &cfg).unwrap();
            match metal.render_frame(&scene, &cfg) {
                Err(error) => failures.push(format!("{name}: {error}")),
                Ok(actual) => {
                    let max_diff = expected
                        .as_raw()
                        .iter()
                        .zip(actual.as_raw())
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    if max_diff > 2 {
                        failures.push(format!("{name}: max_diff={max_diff}"));
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} Metal effect cases failed:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn metal_raster2d_aligned_corners_and_nested_group_order_match_cpu() {
        let metal_exec = MetalComputeExecutor::new().unwrap();
        let cpu = TinySkiaBackend::headless();
        let (w, h) = (192u32, 128u32);
        let cfg = FrameConfig::new(w, h, 0, 30.0);

        let aligned = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: w as f32,
                    h: h as f32,
                    fill: Color::rgb(24, 32, 52),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Rect {
                    x: 16.0,
                    y: 16.0,
                    w: 64.0,
                    h: 48.0,
                    fill: Color::rgb(235, 95, 45),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
            ],
        };
        let aligned_metal = metal_exec.render_frame(&aligned, &cfg).unwrap();
        let aligned_cpu = cpu.render_frame(&aligned, &cfg).unwrap();
        for (cx, cy) in [(15, 15), (80, 15), (15, 64), (80, 64)] {
            assert_eq!(
                aligned_metal.get_pixel(cx, cy),
                aligned_cpu.get_pixel(cx, cy),
                "exterior corner ({cx}, {cy}) leaked coverage"
            );
        }

        let nested = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: w as f32,
                    h: h as f32,
                    fill: Color::rgb(24, 32, 52),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Group {
                    transform: Transform2D::translate(96.0, 64.0).with_rotate(10.0),
                    opacity: 1.0,
                    children: vec![SceneNode::Group {
                        transform: Transform2D::scale(1.5, 0.75),
                        opacity: 0.8,
                        children: vec![SceneNode::Rect {
                            x: -32.0,
                            y: -32.0,
                            w: 64.0,
                            h: 64.0,
                            fill: Color::rgb(235, 95, 45),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        }],
                    }],
                },
            ],
        };
        let nested_metal = metal_exec.render_frame(&nested, &cfg).unwrap();
        let nested_cpu = cpu.render_frame(&nested, &cfg).unwrap();
        let mean_diff: f64 = nested_metal
            .as_raw()
            .iter()
            .zip(nested_cpu.as_raw().iter())
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / (nested_metal.as_raw().len() as f64);
        assert!(
            mean_diff < 1.0,
            "nested Group transform order diverged from CPU oracle (mean_diff={mean_diff:.3})"
        );
    }

    #[test]
    fn metal_pipelines_compile_lazily_on_first_use() {
        let started = Instant::now();
        let exec = MetalComputeExecutor::new().unwrap();
        let init_ms = started.elapsed().as_secs_f64() * 1000.0;
        eprintln!("MetalComputeExecutor::new() lazy init: {init_ms:.2} ms");
        assert!(exec.raster2d_pipeline.get().is_none());
        assert!(exec.compute_lib.get().is_none());
        assert!(exec.box_blur_pipeline.get().is_none());
        assert!(exec.color_matrix_pipeline.get().is_none());
        assert!(exec.lut3d_pipeline.get().is_none());
        assert!(exec.composite_over_pipeline.get().is_none());
        assert!(exec.surface_out_pipeline.get().is_none());
        assert!(exec.nv12_pipeline.get().is_none());
        assert!(exec.p010_pipeline.get().is_none());

        let scene = Scene {
            nodes: vec![SceneNode::Rect {
                x: 8.0,
                y: 8.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 80, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        };
        let cfg = FrameConfig::new(64, 64, 0, 30.0);
        exec.render_frame(&scene, &cfg).unwrap();
        assert!(exec.raster2d_pipeline.get().is_some());
        assert!(exec.compute_lib.get().is_none());
        assert!(exec.lut3d_pipeline.get().is_none());
        assert!(exec.nv12_pipeline.get().is_none());
        assert!(exec.p010_pipeline.get().is_none());
    }

    /// Metal has no pass for a shader node, so the CPU rasterizer draws the frame.
    #[test]
    fn a_frame_drawn_by_the_cpu_fallback_hands_on_its_warnings() {
        let Ok(backend) = MetalComputeExecutor::new() else {
            println!("Metal device unavailable; skipping fallback warning test");
            return;
        };
        let scene = Scene {
            nodes: vec![SceneNode::Shader {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                source: "return vec4<f32>(uv, 0.5, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 1.0,
            }],
        };
        backend
            .render_frame(&scene, &FrameConfig::new(16, 16, 0, 30.0))
            .unwrap();

        assert_eq!(
            backend.take_warnings(),
            vec![crate::SHADER_PLACEHOLDER_WARNING.to_string()]
        );
    }
}
