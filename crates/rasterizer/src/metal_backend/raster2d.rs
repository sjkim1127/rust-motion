//! Native Apple Silicon Metal `Raster2D` analytic render pipeline.
//!
//! Draws rectangles (with optional rounded corners and strokes), circles,
//! linear/radial gradients (up to 16 stops), transformed groups, and simple
//! normal-blend opacity layers directly on the GPU via `MTLRenderCommandEncoder`
//! with premultiplied sRGB alpha blending — zero CPU pixmap allocation and zero
//! texture upload.

use std::sync::Mutex;

use metal::{
    Buffer, CommandBufferRef, Device, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType,
    MTLResourceOptions, MTLStoreAction, RenderPassDescriptor, RenderPipelineDescriptor,
    RenderPipelineState, TextureRef,
};
use tiny_skia::Transform;

use crate::backend::RasterError;
use crate::render_ir::ClearOp;
use crate::scene::{BlendMode, Color, GradientStop, SceneNode};

const MAX_GRADIENT_STOPS: usize = 16;

const METAL_RASTER2D_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Globals {
    float2 resolution;
    float2 _pad;
};

struct RasterInstance {
    // x = kind (0=rect, 1=circle, 2=linear_grad, 3=radial_grad),
    // y = stop_count, z = has_stroke, w = reserved
    uint4 kind_data;
    // Draw quad bounds in local space: [x, y, w, h]
    float4 bounds;
    // Shape bounds (without stroke expansion) in local space
    float4 shape;
    // Straight sRGB 0..1 colors
    float4 fill;
    float4 stroke;
    // x = corner_radius, y = stroke_width, z = angle_rad, w = opacity
    float4 params;
    // Affine transform rows: x' = dot(tx.xyz, float3(x, y, 1))
    float4 tx;
    float4 ty;
    float4 stop_positions[4];
    float4 stop_colors[16];
};

struct VertexOut {
    float4 position [[position]];
    float2 local_pos;
    uint instance_index [[flat]];
};

static inline float4 to_clip(float2 px, float2 res) {
    float2 ndc = float2(
        px.x / max(res.x, 1.0) * 2.0 - 1.0,
        -px.y / max(res.y, 1.0) * 2.0 + 1.0
    );
    return float4(ndc, 0.0, 1.0);
}

vertex VertexOut vs_raster2d(
    constant Globals& globals [[buffer(0)]],
    const device RasterInstance* instances [[buffer(1)]],
    uint vid [[vertex_id]],
    uint iid [[instance_id]])
{
    const device RasterInstance& inst = instances[iid];
    float x = inst.bounds.x;
    float y = inst.bounds.y;
    float w = inst.bounds.z;
    float h = inst.bounds.w;
    float2 local;
    switch (vid) {
        case 0u: local = float2(x,     y + h); break;
        case 1u: local = float2(x + w, y + h); break;
        case 2u: local = float2(x,     y    ); break;
        case 3u: local = float2(x,     y    ); break;
        case 4u: local = float2(x + w, y + h); break;
        default: local = float2(x + w, y    ); break;
    }
    float3 v = float3(local, 1.0);
    float2 world = float2(dot(inst.tx.xyz, v), dot(inst.ty.xyz, v));
    VertexOut out;
    out.position = to_clip(world, globals.resolution);
    out.local_pos = local;
    out.instance_index = iid;
    return out;
}

static inline float get_stop_pos(const device RasterInstance& inst, uint i) {
    return inst.stop_positions[i / 4u][i % 4u];
}

static inline float4 sample_gradient(const device RasterInstance& inst, float t) {
    uint count = inst.kind_data.y;
    if (count == 0u) {
        return float4(0.0);
    }
    if (count == 1u) {
        return inst.stop_colors[0];
    }
    float tc = clamp(t, 0.0, 1.0);
    float p0 = get_stop_pos(inst, 0u);
    if (tc <= p0) {
        return inst.stop_colors[0];
    }
    for (uint i = 1u; i < count; i++) {
        float p1 = get_stop_pos(inst, i);
        if (tc <= p1) {
            float span = max(p1 - p0, 1e-6);
            float f = clamp((tc - p0) / span, 0.0, 1.0);
            return mix(inst.stop_colors[i - 1u], inst.stop_colors[i], f);
        }
        p0 = p1;
    }
    return inst.stop_colors[count - 1u];
}

static inline float sd_rounded_box(float2 p, float2 half_size, float r) {
    float rr = clamp(r, 0.0, min(half_size.x, half_size.y));
    float2 q = abs(p) - (half_size - float2(rr));
    return length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

static inline float4 premul(float4 straight) {
    return float4(straight.rgb * straight.a, straight.a);
}

static inline float4 source_over(float4 src_pm, float4 dst_pm) {
    return src_pm + dst_pm * (1.0 - src_pm.a);
}

fragment float4 fs_raster2d(
    VertexOut in [[stage_in]],
    const device RasterInstance* instances [[buffer(1)]])
{
    const device RasterInstance& inst = instances[in.instance_index];
    uint kind = inst.kind_data.x;
    float opacity = clamp(inst.params.w, 0.0, 1.0);

    float d = 0.0;
    float4 fill_col = inst.fill;

    if (kind == 0u) {
        // Rect (optionally rounded)
        float2 half_size = inst.shape.zw * 0.5;
        float2 center = inst.shape.xy + half_size;
        d = sd_rounded_box(in.local_pos - center, half_size, inst.params.x);
    } else if (kind == 1u) {
        // Circle
        float2 delta = in.local_pos - inst.shape.xy;
        d = length(delta) - inst.shape.z;
    } else if (kind == 2u) {
        // Linear gradient rect
        float2 half_size = inst.shape.zw * 0.5;
        float2 center = inst.shape.xy + half_size;
        float2 rel = in.local_pos - center;
        d = sd_rounded_box(rel, half_size, 0.0);
        float half_diag = max(length(half_size), 1e-6);
        float angle = inst.params.z;
        float2 dir = float2(sin(angle), cos(angle));
        float t = dot(rel, dir) / (2.0 * half_diag) + 0.5;
        fill_col = sample_gradient(inst, t);
    } else {
        // Radial gradient circle
        float2 delta = in.local_pos - inst.shape.xy;
        float r = max(inst.shape.z, 1e-6);
        d = length(delta) - r;
        float t = length(delta) / r;
        fill_col = sample_gradient(inst, t);
    }

    float aa = max(length(float2(dfdx(d), dfdy(d))), 1e-4);
    float fill_cov = clamp(0.5 - d / aa, 0.0, 1.0);
    float4 out_pm = premul(float4(fill_col.rgb, fill_col.a * opacity * fill_cov));

    if (inst.kind_data.z != 0u && inst.params.y > 0.0) {
        float stroke_d = abs(d) - inst.params.y * 0.5;
        float stroke_cov = clamp(0.5 - stroke_d / aa, 0.0, 1.0);
        float4 stroke_pm = premul(float4(inst.stroke.rgb, inst.stroke.a * opacity * stroke_cov));
        out_pm = source_over(stroke_pm, out_pm);
    }

    return out_pm;
}
"#;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct MetalGlobals {
    resolution: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub(crate) struct MetalRasterInstance {
    pub(crate) kind_data: [u32; 4],
    pub(crate) bounds: [f32; 4],
    pub(crate) shape: [f32; 4],
    pub(crate) fill: [f32; 4],
    pub(crate) stroke: [f32; 4],
    pub(crate) params: [f32; 4],
    pub(crate) tx: [f32; 4],
    pub(crate) ty: [f32; 4],
    pub(crate) stop_positions: [[f32; 4]; 4],
    pub(crate) stop_colors: [[f32; 4]; 16],
}

impl MetalRasterInstance {
    fn base(kind: u32, opacity: f32, transform: Transform) -> Self {
        Self {
            kind_data: [kind, 0, 0, 0],
            bounds: [0.0; 4],
            shape: [0.0; 4],
            fill: [0.0; 4],
            stroke: [0.0; 4],
            params: [0.0, 0.0, 0.0, opacity.clamp(0.0, 1.0)],
            tx: [transform.sx, transform.kx, transform.tx, 0.0],
            ty: [transform.ky, transform.sy, transform.ty, 0.0],
            stop_positions: [[0.0; 4]; 4],
            stop_colors: [[0.0; 4]; 16],
        }
    }

    fn set_stops(&mut self, stops: &[GradientStop]) -> bool {
        if stops.is_empty() || stops.len() > MAX_GRADIENT_STOPS {
            return false;
        }
        let mut prev_pos = f32::NEG_INFINITY;
        for (i, stop) in stops.iter().enumerate() {
            if !stop.position.is_finite() || stop.position < prev_pos {
                return false;
            }
            prev_pos = stop.position;
            self.stop_positions[i / 4][i % 4] = stop.position;
            self.stop_colors[i] = color_to_srgb_f4(stop.color);
        }
        self.kind_data[1] = stops.len() as u32;
        true
    }
}

fn color_to_srgb_f4(c: Color) -> [f32; 4] {
    [
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        f32::from(c.a) / 255.0,
    ]
}

/// Compile a slice of scene nodes into native Metal analytic instances.
/// Returns `None` if any node requires features handled by the CPU reference path.
pub(crate) fn try_compile_nodes(nodes: &[SceneNode]) -> Option<Vec<MetalRasterInstance>> {
    let mut out = Vec::with_capacity(nodes.len());
    compile_recursive(nodes, Transform::identity(), 1.0, &mut out)?;
    Some(out)
}

fn compile_recursive(
    nodes: &[SceneNode],
    transform: Transform,
    opacity: f32,
    out: &mut Vec<MetalRasterInstance>,
) -> Option<()> {
    for node in nodes {
        match node {
            SceneNode::Rect {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                stroke_width,
                corner_radius,
            } => {
                if !(*x).is_finite()
                    || !(*y).is_finite()
                    || !(*w).is_finite()
                    || !(*h).is_finite()
                    || !(*stroke_width).is_finite()
                    || !(*corner_radius).is_finite()
                    || *w <= 0.0
                    || *h <= 0.0
                {
                    return None;
                }
                let active_stroke = stroke.filter(|_| *stroke_width > 0.0);
                let pad = active_stroke
                    .map(|_| stroke_width * 0.5 + 1.5)
                    .unwrap_or(1.5);
                let mut inst = MetalRasterInstance::base(0, opacity, transform);
                inst.bounds = [x - pad, y - pad, w + pad * 2.0, h + pad * 2.0];
                inst.shape = [*x, *y, *w, *h];
                inst.fill = color_to_srgb_f4(*fill);
                inst.params[0] = corner_radius.max(0.0);
                if let Some(sc) = active_stroke {
                    inst.kind_data[2] = 1;
                    inst.stroke = color_to_srgb_f4(sc);
                    inst.params[1] = *stroke_width;
                }
                out.push(inst);
            }
            SceneNode::Circle {
                cx,
                cy,
                r,
                fill,
                stroke,
                stroke_width,
            } => {
                if !(*cx).is_finite()
                    || !(*cy).is_finite()
                    || !(*r).is_finite()
                    || !(*stroke_width).is_finite()
                    || *r <= 0.0
                {
                    return None;
                }
                let active_stroke = stroke.filter(|_| *stroke_width > 0.0);
                let pad = active_stroke
                    .map(|_| stroke_width * 0.5 + 1.5)
                    .unwrap_or(1.5);
                let ext = *r + pad;
                let mut inst = MetalRasterInstance::base(1, opacity, transform);
                inst.bounds = [cx - ext, cy - ext, ext * 2.0, ext * 2.0];
                inst.shape = [*cx, *cy, *r, 0.0];
                inst.fill = color_to_srgb_f4(*fill);
                if let Some(sc) = active_stroke {
                    inst.kind_data[2] = 1;
                    inst.stroke = color_to_srgb_f4(sc);
                    inst.params[1] = *stroke_width;
                }
                out.push(inst);
            }
            SceneNode::LinearGradient {
                x,
                y,
                w,
                h,
                angle_deg,
                stops,
            } => {
                if !(*x).is_finite()
                    || !(*y).is_finite()
                    || !(*w).is_finite()
                    || !(*h).is_finite()
                    || !(*angle_deg).is_finite()
                    || *w <= 0.0
                    || *h <= 0.0
                {
                    return None;
                }
                let pad = 1.5;
                let mut inst = MetalRasterInstance::base(2, opacity, transform);
                if !inst.set_stops(stops) {
                    return None;
                }
                inst.bounds = [x - pad, y - pad, w + pad * 2.0, h + pad * 2.0];
                inst.shape = [*x, *y, *w, *h];
                inst.params[2] = angle_deg.to_radians();
                out.push(inst);
            }
            SceneNode::RadialGradient { cx, cy, r, stops } => {
                if !(*cx).is_finite() || !(*cy).is_finite() || !(*r).is_finite() || *r <= 0.0 {
                    return None;
                }
                let ext = *r + 1.5;
                let mut inst = MetalRasterInstance::base(3, opacity, transform);
                if !inst.set_stops(stops) {
                    return None;
                }
                inst.bounds = [cx - ext, cy - ext, ext * 2.0, ext * 2.0];
                inst.shape = [*cx, *cy, *r, 0.0];
                out.push(inst);
            }
            SceneNode::Group {
                transform: t,
                opacity: group_opacity,
                children,
            } => {
                if !(*group_opacity).is_finite() {
                    return None;
                }
                let next_t = transform.post_concat(t.to_tiny_skia());
                compile_recursive(
                    children,
                    next_t,
                    opacity * group_opacity.clamp(0.0, 1.0),
                    out,
                )?;
            }
            SceneNode::Layer {
                opacity: layer_opacity,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                filters,
                shadow: None,
                children,
                ..
            } if filters.is_empty() && *layer_opacity >= 1.0 => {
                compile_recursive(children, transform, opacity, out)?;
            }
            // Non-overlapping single-child normal opacity layer is exact via opacity multiplication.
            SceneNode::Layer {
                opacity: layer_opacity,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                filters,
                shadow: None,
                children,
                ..
            } if filters.is_empty() && children.len() == 1 && (*layer_opacity).is_finite() => {
                compile_recursive(
                    children,
                    transform,
                    opacity * layer_opacity.clamp(0.0, 1.0),
                    out,
                )?;
            }
            _ => return None,
        }
    }
    Some(())
}

const MAX_INLINE_INSTANCE_BYTES: u64 = 4096;
const MAX_POOLED_INSTANCE_BUFFERS: usize = 8;

/// Native Metal analytic 2D render pipeline state.
pub(crate) struct MetalRaster2dPipeline {
    pso: RenderPipelineState,
    buffer_pool: Mutex<Vec<Buffer>>,
}

impl MetalRaster2dPipeline {
    pub(crate) fn new(device: &Device) -> Result<Self, RasterError> {
        let opts = metal::CompileOptions::new();
        let lib = device
            .new_library_with_source(METAL_RASTER2D_MSL, &opts)
            .map_err(|e| RasterError::Init(format!("Metal Raster2D MSL compile error: {e}")))?;
        let vs = lib
            .get_function("vs_raster2d", None)
            .map_err(|e| RasterError::Init(format!("Missing vs_raster2d: {e}")))?;
        let fs = lib
            .get_function("fs_raster2d", None)
            .map_err(|e| RasterError::Init(format!("Missing fs_raster2d: {e}")))?;

        let desc = RenderPipelineDescriptor::new();
        desc.set_label("rust_motion_metal_raster2d");
        desc.set_vertex_function(Some(&vs));
        desc.set_fragment_function(Some(&fs));
        let att = desc.color_attachments().object_at(0).unwrap();
        att.set_pixel_format(MTLPixelFormat::RGBA8Unorm);
        att.set_blending_enabled(true);
        // Premultiplied source-over: src * 1 + dst * (1 - src.a)
        att.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
        att.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
        att.set_source_rgb_blend_factor(metal::MTLBlendFactor::One);
        att.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
        att.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
        att.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

        let pso = device
            .new_render_pipeline_state(&desc)
            .map_err(|e| RasterError::Init(format!("Metal Raster2D PSO creation failed: {e}")))?;
        Ok(Self {
            pso,
            buffer_pool: Mutex::new(Vec::new()),
        })
    }

    fn acquire_instance_buffer(&self, device: &Device, needed_bytes: u64) -> Buffer {
        if let Ok(mut pool) = self.buffer_pool.lock() {
            if let Some(pos) = pool.iter().position(|b| b.length() >= needed_bytes) {
                return pool.swap_remove(pos);
            }
        }
        let alloc_bytes = needed_bytes.next_power_of_two().max(4096);
        device.new_buffer(alloc_bytes, MTLResourceOptions::StorageModeShared)
    }

    pub(crate) fn release_instance_buffers(&self, buffers: Vec<Buffer>) {
        if buffers.is_empty() {
            return;
        }
        if let Ok(mut pool) = self.buffer_pool.lock() {
            for buf in buffers {
                if pool.len() < MAX_POOLED_INSTANCE_BUFFERS && buf.length() <= 16 * 1024 * 1024 {
                    pool.push(buf);
                }
            }
        }
    }

    pub(crate) fn encode(
        &self,
        device: &Device,
        cmd: &CommandBufferRef,
        target: &TextureRef,
        width: u32,
        height: u32,
        clear: ClearOp,
        instances: &[MetalRasterInstance],
    ) -> Option<Buffer> {
        let pass_desc = RenderPassDescriptor::new();
        let att = pass_desc.color_attachments().object_at(0).unwrap();
        att.set_texture(Some(target));
        att.set_store_action(MTLStoreAction::Store);
        match clear {
            ClearOp::Clear(c) => {
                att.set_load_action(MTLLoadAction::Clear);
                let a = f64::from(c.a) / 255.0;
                att.set_clear_color(metal::MTLClearColor::new(
                    f64::from(c.r) / 255.0 * a,
                    f64::from(c.g) / 255.0 * a,
                    f64::from(c.b) / 255.0 * a,
                    a,
                ));
            }
            ClearOp::Load => {
                att.set_load_action(MTLLoadAction::Load);
            }
            ClearOp::DontCare => {
                att.set_load_action(MTLLoadAction::DontCare);
            }
        }

        let mut used_buffer = None;
        let enc = cmd.new_render_command_encoder(pass_desc);
        if !instances.is_empty() {
            enc.set_render_pipeline_state(&self.pso);
            let globals = MetalGlobals {
                resolution: [width as f32, height as f32],
                _pad: [0.0, 0.0],
            };
            enc.set_vertex_bytes(
                0,
                std::mem::size_of::<MetalGlobals>() as u64,
                (&globals as *const MetalGlobals).cast(),
            );
            let inst_bytes = std::mem::size_of_val(instances) as u64;
            if inst_bytes <= MAX_INLINE_INSTANCE_BYTES {
                enc.set_vertex_bytes(1, inst_bytes, instances.as_ptr().cast());
                enc.set_fragment_bytes(1, inst_bytes, instances.as_ptr().cast());
            } else {
                // Unified memory shared pooled buffer (zero copy on Apple Silicon).
                let inst_buf = self.acquire_instance_buffer(device, inst_bytes);
                // SAFETY: `inst_buf` has `StorageModeShared` and capacity >= `inst_bytes`;
                // it is exclusively owned until submitted and only recycled after completion.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        instances.as_ptr().cast::<u8>(),
                        inst_buf.contents().cast::<u8>(),
                        inst_bytes as usize,
                    );
                }
                enc.set_vertex_buffer(1, Some(&inst_buf), 0);
                enc.set_fragment_buffer(1, Some(&inst_buf), 0);
                used_buffer = Some(inst_buf);
            }
            enc.draw_primitives_instanced(MTLPrimitiveType::Triangle, 0, 6, instances.len() as u64);
        }
        enc.end_encoding();
        used_buffer
    }
}
