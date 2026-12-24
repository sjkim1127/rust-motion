//! The channel-table and point-colour compute kernels (see `render_ir::color_ops`).

use super::types::bytemuck_cast;
use super::{WgpuBackend, RENDER_FORMAT};
use wgpu::util::DeviceExt;

/// Every formula mirrors `tiny_skia_backend::filters`, which works on 8-bit
/// premultiplied pixels and rounds after each filter.
const COLOR_WGSL: &str = r#"
struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;

const STRIDE: u32 = 16u;

fn load_bytes(coord: vec2<i32>) -> vec4<f32> {
    return floor(textureLoad(src_tex, coord, 0) * 255.0 + 0.5);
}

fn store_bytes(coord: vec2<i32>, pixel: vec4<f32>) {
    textureStore(dst_tex, coord, pixel / 255.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_channel_table(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let pixel = load_bytes(coord);
    let row = u32(pixel.a) * 256u;
    let r = (u32(values[row + u32(pixel.r)])) & 255u;
    let g = (u32(values[row + u32(pixel.g)]) >> 8u) & 255u;
    let b = (u32(values[row + u32(pixel.b)]) >> 16u) & 255u;
    store_bytes(coord, vec4<f32>(f32(r), f32(g), f32(b), pixel.a));
}

fn round_half_up(value: vec3<f32>, alpha: f32) -> vec3<f32> {
    return clamp(floor(value + 0.5), vec3<f32>(0.0), vec3<f32>(alpha));
}

fn luma601(c: vec3<f32>) -> f32 {
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}

fn hue_rotate(rgb: vec3<f32>, shift: f32) -> vec3<f32> {
    let high = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    let delta = high - low;
    var saturation = 0.0;
    if high > 0.0 {
        saturation = delta / high;
    }
    var hue = 0.0;
    if abs(delta) >= 1e-6 {
        if abs(high - rgb.r) < 1e-6 {
            hue = 60.0 * (((rgb.g - rgb.b) / delta) % 6.0);
        } else if abs(high - rgb.g) < 1e-6 {
            hue = 60.0 * ((rgb.b - rgb.r) / delta + 2.0);
        } else {
            hue = 60.0 * ((rgb.r - rgb.g) / delta + 4.0);
        }
    }
    if hue < 0.0 {
        hue += 360.0;
    }
    hue = (hue + shift) % 360.0;
    let c = high * saturation;
    let x = c * (1.0 - abs(((hue / 60.0) % 2.0) - 1.0));
    let m = high - c;
    var out = vec3<f32>(c, 0.0, x);
    switch u32(hue / 60.0) {
        case 0u: { out = vec3<f32>(c, x, 0.0); }
        case 1u: { out = vec3<f32>(x, c, 0.0); }
        case 2u: { out = vec3<f32>(0.0, c, x); }
        case 3u: { out = vec3<f32>(0.0, x, c); }
        case 4u: { out = vec3<f32>(x, 0.0, c); }
        default: {}
    }
    return out + vec3<f32>(m);
}

fn vignette_factor(base: u32, gid: vec2<u32>) -> f32 {
    let offset = values[base + 1u];
    let darkness = values[base + 2u];
    let roundness = values[base + 3u];
    let uv = (vec2<f32>(gid) + vec2<f32>(0.5)) / vec2<f32>(f32(size.width), f32(size.height));
    let p = 2.0 * abs(uv - vec2<f32>(0.5));
    let d = (1.0 - roundness) * max(p.x, p.y) + roundness * length(p);
    if d <= offset {
        return 1.0;
    }
    let max_diag = (1.0 - roundness) + roundness * sqrt(2.0);
    let t = clamp((d - offset) / max(max_diag - offset, 1e-5), 0.0, 1.0);
    return 1.0 - darkness * (t * t * (3.0 - 2.0 * t));
}

fn color_key(base: u32, pixel: vec4<f32>) -> vec4<f32> {
    let alpha = pixel.a;
    if alpha <= 0.25 {
        return pixel;
    }
    var u = pixel.rgb / alpha;
    let key = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
    let similarity = values[base + 4u];
    let smoothness = values[base + 5u];
    let spill = values[base + 6u];
    let edge0 = max(similarity - smoothness, 0.0);
    let edge1 = min(similarity + smoothness, 1.0);
    let diff = u - key;
    let dist = clamp(sqrt(dot(diff, diff)) / sqrt(3.0), 0.0, 1.0);
    var mask = 0.0;
    if edge1 > edge0 {
        let t = clamp((dist - edge0) / (edge1 - edge0), 0.0, 1.0);
        mask = t * t * (3.0 - 2.0 * t);
    } else if dist >= similarity {
        mask = 1.0;
    }
    if spill > 0.0 {
        if key.g > key.r && key.g > key.b {
            let limit = (u.r + u.b) / 2.0;
            if u.g > limit {
                u.g = u.g * (1.0 - spill) + limit * spill;
            }
        } else if key.b > key.r && key.b > key.g {
            let limit = (u.r + u.g) / 2.0;
            if u.b > limit {
                u.b = u.b * (1.0 - spill) + limit * spill;
            }
        } else if key.r > key.g && key.r > key.b {
            let limit = (u.g + u.b) / 2.0;
            if u.r > limit {
                u.r = u.r * (1.0 - spill) + limit * spill;
            }
        }
    }
    let new_alpha = clamp(floor(alpha * mask + 0.5), 0.0, 255.0);
    return vec4<f32>(round_half_up(u * new_alpha, new_alpha), new_alpha);
}

fn point_op(base: u32, pixel: vec4<f32>, gid: vec2<u32>) -> vec4<f32> {
    let kind = u32(values[base]);
    let alpha = pixel.a;
    switch kind {
        case 1u: {
            let gray = 0.2126 * pixel.r + 0.7152 * pixel.g + 0.0722 * pixel.b;
            let amount = values[base + 1u];
            let mixed = pixel.rgb + (vec3<f32>(gray) - pixel.rgb) * amount;
            return vec4<f32>(round_half_up(mixed, alpha), alpha);
        }
        case 7u: {
            let factor = vignette_factor(base, gid);
            return vec4<f32>(round_half_up(pixel.rgb * factor, alpha), alpha);
        }
        case 8u: {
            return color_key(base, pixel);
        }
        default: {}
    }
    if alpha == 0.0 {
        return pixel;
    }
    // The remaining operations work on straight colour in 0..255.
    var c = (pixel.rgb / alpha) * 255.0;
    switch kind {
        case 2u: {
            let luma = luma601(c);
            let factor = values[base + 1u];
            c = clamp(vec3<f32>(luma) + (c - vec3<f32>(luma)) * factor,
                      vec3<f32>(0.0), vec3<f32>(255.0));
        }
        case 3u: {
            c = hue_rotate(pixel.rgb / alpha, values[base + 1u]) * 255.0;
        }
        case 4u: {
            let tint = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
            let amount = values[base + 4u];
            c = c * (1.0 - amount) + tint * amount;
        }
        case 5u: {
            let primary = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
            let secondary = vec3<f32>(values[base + 4u], values[base + 5u], values[base + 6u]);
            let luma = clamp(luma601(c) / 255.0, 0.0, 1.0);
            c = primary * (1.0 - luma) + secondary * luma;
        }
        case 6u: {
            let contrast = values[base + 1u];
            let saturation = values[base + 2u];
            let inverse_gamma = values[base + 3u];
            let tint = vec3<f32>(values[base + 4u], values[base + 5u], values[base + 6u]);
            let amount = values[base + 7u];
            // pow(0, y) is undefined in WGSL, so zero is handled on its own.
            let unit = clamp(c / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
            c = 255.0 * select(pow(unit, vec3<f32>(inverse_gamma)), vec3<f32>(0.0),
                               unit <= vec3<f32>(0.0));
            c = (c - vec3<f32>(128.0)) * contrast + vec3<f32>(128.0);
            let luma = luma601(c);
            c = vec3<f32>(luma) + (c - vec3<f32>(luma)) * saturation;
            c = c * (1.0 - amount) + tint * amount;
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(255.0));
        }
        default: {}
    }
    return vec4<f32>(round_half_up((c / 255.0) * alpha, alpha), alpha);
}

@compute @workgroup_size(8, 8, 1)
fn cs_point_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    var pixel = load_bytes(coord);
    let count = u32(values[0]);
    for (var i = 0u; i < count; i++) {
        pixel = point_op(1u + i * STRIDE, pixel, gid.xy);
    }
    store_bytes(coord, pixel);
}
"#;

pub(crate) struct ColorPipelines {
    bind_group_layout: wgpu::BindGroupLayout,
    channel_table: wgpu::ComputePipeline,
    point_color: wgpu::ComputePipeline,
}

impl ColorPipelines {
    pub(crate) fn new(device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_color_shader"),
            source: wgpu::ShaderSource::Wgsl(COLOR_WGSL.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compute_color_bgl"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: RENDER_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                ),
                entry(2, buffer(wgpu::BufferBindingType::Uniform)),
                entry(
                    3,
                    buffer(wgpu::BufferBindingType::Storage { read_only: true }),
                ),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compute_color_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &shader,
                entry_point,
                compilation_options: Default::default(),
                cache,
            })
        };
        let channel_table = pipeline("cs_channel_table");
        let point_color = pipeline("cs_point_color");
        Self {
            bind_group_layout,
            channel_table,
            point_color,
        }
    }
}

impl WgpuBackend {
    /// Run the channel-table kernel (`table` true) or the point-colour kernel.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_color_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        table: bool,
        values: &[f32],
    ) {
        let pipelines = self
            .ctx
            .compute
            .color(&self.ctx.device, self.ctx.pipeline_cache());
        let size = [width, height, 0, 0];
        let buffer = |label, contents: &[u8], usage| {
            self.ctx
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                })
        };
        let uniforms = buffer(
            "compute_color_uniforms",
            bytemuck_cast(&[size]),
            wgpu::BufferUsages::UNIFORM,
        );
        let storage = buffer(
            "compute_color_values",
            bytemuck_cast(values),
            wgpu::BufferUsages::STORAGE,
        );
        let bind_group = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_color_bg"),
                layout: &pipelines.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniforms.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: storage.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_color"),
            timestamp_writes: None,
        });
        pass.set_pipeline(if table {
            &pipelines.channel_table
        } else {
            &pipelines.point_color
        });
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
}
