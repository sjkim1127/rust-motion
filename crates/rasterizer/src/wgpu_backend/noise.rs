//! GPU fractal noise: a compute port of `vfx::generate_fractal_noise_pixmap`.
//!
//! The shader follows the CPU code step for step (same hashes, lattice
//! offsets, octave loop and rounding), so a noise node renders the same on
//! either path up to float rounding in the last bit. That lets streams draw
//! noise nodes on the GPU instead of in a CPU island.

use super::*;
use crate::vfx::{FractalNoise, FractalNoiseType, FractalType};
use wgpu::util::DeviceExt;

pub(super) const NOISE_WGSL: &str = r#"
struct NoiseParams {
    width: u32,
    height: u32,
    origin_x: i32,
    origin_y: i32,
    noise_w: u32,
    noise_h: u32,
    octaves: u32,
    noise_type: u32,
    fractal_type: u32,
    scale_x: f32,
    scale_y: f32,
    seed_x: f32,
    seed_y: f32,
    evolution: f32,
    contrast: f32,
    brightness: f32,
    has_transform: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    inv_row0: vec4<f32>,
    inv_row1: vec4<f32>,
};

@group(0) @binding(0) var noise_dst: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(1) var<uniform> noise: NoiseParams;

fn hash_u32(n: u32) -> u32 {
    var x = n;
    x = ((x >> 16u) ^ x) * 0x45d9f3bu;
    x = ((x >> 16u) ^ x) * 0x45d9f3bu;
    return (x >> 16u) ^ x;
}

// Runtime i32 multiplication wraps, as `wrapping_mul` does on the CPU.
fn hash_bits(c: vec3<i32>) -> u32 {
    let n = (c.x * 73856093) ^ (c.y * 19349663) ^ (c.z * 83492791);
    return hash_u32(bitcast<u32>(n)) & 0xffffffu;
}

fn hash_unit(c: vec3<i32>) -> f32 {
    return f32(hash_bits(c)) / 16777215.0;
}

fn hash_index(c: vec3<i32>, buckets: u32) -> i32 {
    return i32(hash_bits(c) * buckets / 16777215u);
}

fn grad3(h: i32, x: f32, y: f32, z: f32) -> f32 {
    let u = select(y, x, h < 8);
    var v = z;
    if h < 4 {
        v = y;
    } else if h == 12 || h == 14 {
        v = x;
    }
    return select(-u, u, (h & 1) == 0) + select(-v, v, (h & 2) == 0);
}

fn perlin_corner(i: vec3<i32>, o: vec3<i32>, f: vec3<f32>) -> f32 {
    let d = f - vec3<f32>(o);
    return grad3(hash_index(i + o, 16u), d.x, d.y, d.z);
}

fn perlin_3d(p: vec3<f32>) -> f32 {
    let fl = floor(p);
    let i = vec3<i32>(fl);
    let f = p - fl;
    let s = f * f * (3.0 - 2.0 * f);

    let c000 = perlin_corner(i, vec3<i32>(0, 0, 0), f);
    let c100 = perlin_corner(i, vec3<i32>(1, 0, 0), f);
    let c010 = perlin_corner(i, vec3<i32>(0, 1, 0), f);
    let c110 = perlin_corner(i, vec3<i32>(1, 1, 0), f);
    let c001 = perlin_corner(i, vec3<i32>(0, 0, 1), f);
    let c101 = perlin_corner(i, vec3<i32>(1, 0, 1), f);
    let c011 = perlin_corner(i, vec3<i32>(0, 1, 1), f);
    let c111 = perlin_corner(i, vec3<i32>(1, 1, 1), f);

    let x00 = c000 * (1.0 - s.x) + c100 * s.x;
    let x10 = c010 * (1.0 - s.x) + c110 * s.x;
    let x01 = c001 * (1.0 - s.x) + c101 * s.x;
    let x11 = c011 * (1.0 - s.x) + c111 * s.x;
    let y0 = x00 * (1.0 - s.y) + x10 * s.y;
    let y1 = x01 * (1.0 - s.y) + x11 * s.y;
    return clamp(y0 * (1.0 - s.z) + y1 * s.z, -1.0, 1.0);
}

fn simplex_contrib(c: vec3<i32>, p: vec3<f32>) -> f32 {
    let t = 0.6 - p.x * p.x - p.y * p.y - p.z * p.z;
    if t <= 0.0 {
        return 0.0;
    }
    let t2 = t * t;
    return t2 * t2 * grad3(hash_index(c, 12u), p.x, p.y, p.z);
}

fn simplex_3d(p: vec3<f32>) -> f32 {
    let s = (p.x + p.y + p.z) * (1.0 / 3.0);
    let ijk = vec3<i32>(floor(p + s));
    let g = f32(ijk.x + ijk.y + ijk.z) * (1.0 / 6.0);
    let p0 = p - (vec3<f32>(ijk) - g);

    var o1 = vec3<i32>(0, 1, 0);
    var o2 = vec3<i32>(1, 1, 0);
    if p0.x >= p0.y {
        if p0.y >= p0.z {
            o1 = vec3<i32>(1, 0, 0);
            o2 = vec3<i32>(1, 1, 0);
        } else if p0.x >= p0.z {
            o1 = vec3<i32>(1, 0, 0);
            o2 = vec3<i32>(1, 0, 1);
        } else {
            o1 = vec3<i32>(0, 0, 1);
            o2 = vec3<i32>(1, 0, 1);
        }
    } else if p0.y < p0.z {
        o1 = vec3<i32>(0, 0, 1);
        o2 = vec3<i32>(0, 1, 1);
    } else if p0.x < p0.z {
        o1 = vec3<i32>(0, 1, 0);
        o2 = vec3<i32>(0, 1, 1);
    }

    let p1 = p0 - vec3<f32>(o1) + (1.0 / 6.0);
    let p2 = p0 - vec3<f32>(o2) + (2.0 / 6.0);
    let p3 = p0 - 1.0 + (3.0 / 6.0);

    let n0 = simplex_contrib(ijk, p0);
    let n1 = simplex_contrib(ijk + o1, p1);
    let n2 = simplex_contrib(ijk + o2, p2);
    let n3 = simplex_contrib(ijk + vec3<i32>(1, 1, 1), p3);
    return clamp((n0 + n1 + n2 + n3) * 32.0, -1.0, 1.0);
}

fn cellular_3d(p: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(p));
    var min_dist = 10.0;
    for (var dz = -1; dz <= 1; dz++) {
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let c = i + vec3<i32>(dx, dy, dz);
                let q = vec3<f32>(c) + vec3<f32>(
                    hash_unit(c),
                    hash_unit(c + vec3<i32>(17, 31, 43)),
                    hash_unit(c + vec3<i32>(59, 71, 89)),
                );
                let d = p - q;
                min_dist = min(min_dist, sqrt(d.x * d.x + d.y * d.y + d.z * d.z));
            }
        }
    }
    return (min(min_dist, 1.4) / 1.4) * 2.0 - 1.0;
}

@compute @workgroup_size(8, 8, 1)
fn cs_fractal_noise(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= noise.width || gid.y >= noise.height {
        return;
    }
    let dst = vec2<i32>(gid.xy);
    var local: vec2<i32>;
    if noise.has_transform != 0u {
        let px = f32(gid.x) + 0.5;
        let py = f32(gid.y) + 0.5;
        let lx = noise.inv_row0.x * px + noise.inv_row0.y * py + noise.inv_row0.z;
        let ly = noise.inv_row1.x * px + noise.inv_row1.y * py + noise.inv_row1.z;
        local = vec2<i32>(i32(floor(lx)), i32(floor(ly)));
    } else {
        local = dst + vec2<i32>(noise.origin_x, noise.origin_y);
    }
    if local.x < 0 || local.y < 0 || u32(local.x) >= noise.noise_w || u32(local.y) >= noise.noise_h {
        textureStore(noise_dst, dst, vec4<f32>(0.0));
        return;
    }

    var sum = 0.0;
    var amp = 1.0;
    var freq = 1.0;
    var max_amp = 0.0;
    for (var oct = 0u; oct < noise.octaves; oct++) {
        let n = vec3<f32>(
            (f32(local.x) / noise.scale_x) * freq + noise.seed_x,
            (f32(local.y) / noise.scale_y) * freq + noise.seed_y,
            noise.evolution * 0.5 + f32(oct) * 1.618,
        );
        var raw: f32;
        switch noise.noise_type {
            case 0u: {
                raw = perlin_3d(n);
            }
            case 2u: {
                raw = cellular_3d(n);
            }
            default: {
                raw = simplex_3d(n);
            }
        }
        var sample = raw;
        if noise.fractal_type == 1u {
            sample = abs(raw) * 2.0 - 1.0;
        } else if noise.fractal_type == 2u {
            sample = (1.0 - abs(raw)) * 2.0 - 1.0;
        }
        sum += sample * amp;
        max_amp += amp;
        amp *= 0.5;
        freq *= 2.0;
    }

    let normalized = sum / max(max_amp, 1e-4);
    let val = (normalized * 0.5 + 0.5) * noise.contrast + noise.brightness;
    // Rust's `round` takes halves away from zero; WGSL's `round` to even.
    let byte = clamp(floor(val * 255.0 + 0.5), 0.0, 255.0);
    let g = byte / 255.0;
    textureStore(noise_dst, dst, vec4<f32>(g, g, g, 1.0));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct NoiseUniforms {
    width: u32,
    height: u32,
    origin_x: i32,
    origin_y: i32,
    noise_w: u32,
    noise_h: u32,
    octaves: u32,
    noise_type: u32,
    fractal_type: u32,
    scale_x: f32,
    scale_y: f32,
    seed_x: f32,
    seed_y: f32,
    evolution: f32,
    contrast: f32,
    brightness: f32,
    has_transform: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    inv_row0: [f32; 4],
    inv_row1: [f32; 4],
}

pub(crate) struct GpuNoisePipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl GpuNoisePipeline {
    pub(crate) fn new(device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fractal_noise_shader"),
            source: wgpu::ShaderSource::Wgsl(NOISE_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fractal_noise_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: RENDER_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fractal_noise_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("fractal_noise_pipeline"),
            layout: Some(&layout),
            module: &shader,
            entry_point: "cs_fractal_noise",
            compilation_options: Default::default(),
            cache,
        });
        Self {
            bind_group_layout,
            pipeline,
        }
    }
}

impl WgpuBackend {
    /// Record a pass that fills `dst_view` (`width x height`) as
    /// [`crate::render_ir::PassOp::FractalNoise`] describes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_fractal_noise(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        config: &FractalNoise,
        origin: [i32; 2],
        size: [u32; 2],
        transform: Option<[f32; 6]>,
    ) {
        let (has_transform, inv_row0, inv_row1) = match transform {
            Some([sx, ky, kx, sy, tx, ty]) => {
                let fwd = tiny_skia::Transform::from_row(sx, ky, kx, sy, tx, ty);
                if let Some(inv) = fwd.invert() {
                    (
                        1u32,
                        [inv.sx, inv.kx, inv.tx, 0.0],
                        [inv.ky, inv.sy, inv.ty, 0.0],
                    )
                } else {
                    (0u32, [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0])
                }
            }
            None => (0u32, [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]),
        };
        // The same clamps `generate_fractal_noise_pixmap` applies.
        let (seed_x, seed_y) = crate::vfx::fractal_noise_seed_offsets(config.seed);
        let params = NoiseUniforms {
            width,
            height,
            origin_x: origin[0],
            origin_y: origin[1],
            noise_w: size[0].max(1),
            noise_h: size[1].max(1),
            octaves: config.complexity.clamp(1, 8),
            noise_type: match config.noise_type {
                FractalNoiseType::Perlin => 0,
                FractalNoiseType::Simplex => 1,
                FractalNoiseType::Cellular => 2,
            },
            fractal_type: match config.fractal_type {
                FractalType::Basic => 0,
                FractalType::Turbulent => 1,
                FractalType::Stringy => 2,
            },
            scale_x: config.scale_x.max(1.0),
            scale_y: config.scale_y.max(1.0),
            seed_x,
            seed_y,
            evolution: config.evolution,
            contrast: config.contrast.max(0.0),
            brightness: config.brightness,
            has_transform,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
            inv_row0,
            inv_row1,
        };
        let noise = self
            .ctx
            .compute
            .noise(&self.ctx.device, self.ctx.pipeline_cache());
        let uniforms = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("fractal_noise_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bind_group = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fractal_noise_bg"),
                layout: &noise.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniforms.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fractal_noise"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&noise.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
}
