//! GPU compute pipelines and dispatch helpers for separable blur and color matrix passes.

use super::*;
use crate::backend::RasterError;
use wgpu::util::DeviceExt;

/// Pixels one box blur invocation covers along the blur axis; matches
/// `BLUR_SEGMENT` in the WGSL below.
const BLUR_SEGMENT: u32 = 64;

const COMPUTE_WGSL: &str = r#"
struct BlurParams {
    width: u32,
    height: u32,
    radius: u32,
    axis: u32,
};

struct ColorMatrixParams {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> blur_params: BlurParams;

// Pixels one invocation blurs along the blur axis. Each invocation sums the
// full window once, then slides it: one add and one subtract per pixel, so the
// cost per pixel barely depends on the radius. The radius grows with the
// frame size (sigma scales with it), which made the direct (2r + 1)-tap loop
// cost pixels x radius.
const BLUR_SEGMENT: i32 = 64;

// Byte value of the pixel `index` along the blur axis of `line`, or zero
// outside the image (edge taps count as transparent, as the CPU reference does).
fn blur_tap(index: i32, line: i32, axis_len: i32, horizontal: bool) -> vec4<u32> {
    if index < 0 || index >= axis_len {
        return vec4<u32>(0u);
    }
    var coord = vec2<i32>(index, line);
    if !horizontal {
        coord = vec2<i32>(line, index);
    }
    let px = textureLoad(src_tex, coord, 0);
    return vec4<u32>(round(clamp(px, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0));
}

// Horizontal: gid.x is the segment and gid.y the row. Vertical: gid.x is the
// column and gid.y the segment, so neighbouring invocations read neighbouring
// pixels in both passes.
@compute @workgroup_size(8, 8, 1)
fn cs_box_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    let horizontal = blur_params.axis == 0u;
    var axis_len = i32(blur_params.width);
    var lines = blur_params.height;
    var segment = gid.x;
    var line = gid.y;
    if !horizontal {
        axis_len = i32(blur_params.height);
        lines = blur_params.width;
        segment = gid.y;
        line = gid.x;
    }
    let start = i32(segment) * BLUR_SEGMENT;
    if line >= lines || start >= axis_len {
        return;
    }
    let row = i32(line);
    let end = min(start + BLUR_SEGMENT, axis_len);
    let r = i32(blur_params.radius);
    let kernel = vec4<u32>(2u * blur_params.radius + 1u);
    var acc = vec4<u32>(0u);
    for (var i = start - r; i <= start + r; i = i + 1) {
        acc = acc + blur_tap(i, row, axis_len, horizontal);
    }
    for (var i = start; i < end; i = i + 1) {
        let out_f = vec4<f32>(acc / kernel) / 255.0;
        var coord = vec2<i32>(i, row);
        if !horizontal {
            coord = vec2<i32>(row, i);
        }
        textureStore(dst_tex, coord, out_f);
        acc = acc + blur_tap(i + r + 1, row, axis_len, horizontal) - blur_tap(i - r, row, axis_len, horizontal);
    }
}

@group(0) @binding(0) var cm_src_tex: texture_2d<f32>;
@group(0) @binding(1) var cm_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> cm_params: ColorMatrixParams;

@compute @workgroup_size(8, 8, 1)
fn cs_color_matrix(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= cm_params.width || gid.y >= cm_params.height {
        return;
    }
    let px = textureLoad(cm_src_tex, vec2<i32>(gid.xy), 0);
    let rgb255 = px.rgb * 255.0;
    let a255 = px.a * 255.0;
    let r = clamp(round(dot(cm_params.row0.xyz, rgb255) + cm_params.row0.w * a255), 0.0, a255) / 255.0;
    let g = clamp(round(dot(cm_params.row1.xyz, rgb255) + cm_params.row1.w * a255), 0.0, a255) / 255.0;
    let b = clamp(round(dot(cm_params.row2.xyz, rgb255) + cm_params.row2.w * a255), 0.0, a255) / 255.0;
    textureStore(cm_dst_tex, vec2<i32>(gid.xy), vec4<f32>(r, g, b, px.a));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurUniforms {
    width: u32,
    height: u32,
    radius: u32,
    axis: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ColorMatrixUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    row0: [f32; 4],
    row1: [f32; 4],
    row2: [f32; 4],
}

pub(crate) struct GpuComputePipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) box_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) color_matrix_pipeline: wgpu::ComputePipeline,
    pub(crate) noise: super::noise::GpuNoisePipeline,
}

impl GpuComputePipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_compute_shader"),
            source: wgpu::ShaderSource::Wgsl(COMPUTE_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compute_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: RENDER_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compute_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let box_blur_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("compute_box_blur_pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: "cs_box_blur",
            compilation_options: Default::default(),
            cache: None,
        });

        let color_matrix_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("compute_color_matrix_pipeline"),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: "cs_color_matrix",
                compilation_options: Default::default(),
                cache: None,
            });

        Self {
            bind_group_layout,
            box_blur_pipeline,
            color_matrix_pipeline,
            noise: super::noise::GpuNoisePipeline::new(device),
        }
    }
}

impl WgpuBackend {
    pub(crate) fn create_compute_texture(
        &self,
        width: u32,
        height: u32,
        label: &str,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RENDER_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    /// A color texture for the general multi-pass path: a pooled one when
    /// available, or a new one. With `clear_into`, a pooled texture is cleared
    /// to transparent, recorded there for the caller to submit before the
    /// pass that first uses it; callers skip that when the first pass writes
    /// every pixel anyway.
    pub(crate) fn acquire_dag_texture(
        &self,
        width: u32,
        height: u32,
        label: &str,
        clear_into: Option<&mut wgpu::CommandEncoder>,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let pooled = self
            .dag_textures
            .lock()
            .ok()
            .and_then(|mut pool| pool.get_mut(&(width, height)).and_then(Vec::pop));
        let Some((texture, view)) = pooled else {
            return self.create_compute_texture(width, height, label);
        };
        // New textures are zero-initialized by wgpu; a reused one holds the
        // last frame's pixels, which a partial write would leave visible.
        let Some(clears) = clear_into else {
            return (texture, view);
        };
        let _clear = clears.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("dag_texture_clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        (texture, view)
    }

    /// Return a texture from [`WgpuBackend::acquire_dag_texture`] to the pool.
    /// Work already submitted that uses it still runs first: the queue
    /// executes in submission order, so a later frame's writes wait for it.
    pub(crate) fn release_dag_texture(
        &self,
        width: u32,
        height: u32,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    ) {
        // Enough for every color resource of one frame's plan at a size.
        const MAX_POOLED_PER_SIZE: usize = 8;
        if let Ok(mut pool) = self.dag_textures.lock() {
            let entry = pool.entry((width, height)).or_default();
            if entry.len() < MAX_POOLED_PER_SIZE {
                entry.push((texture, view));
            }
        }
    }

    pub(crate) fn upload_rgba_texture(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: &str,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let (texture, view) = self.create_compute_texture(width, height, label);
        self.ctx.queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        (texture, view)
    }

    pub(crate) fn encode_box_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius: u32,
        vertical: bool,
    ) {
        let params = BlurUniforms {
            width,
            height,
            radius,
            axis: if vertical { 1 } else { 0 },
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_blur_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_blur_bg"),
                layout: &self.ctx.compute.bind_group_layout,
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
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(if vertical {
                "compute_box_blur_v"
            } else {
                "compute_box_blur_h"
            }),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.ctx.compute.box_blur_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        // One invocation per BLUR_SEGMENT pixels along the axis, per line.
        let (x_invocations, y_invocations) = if vertical {
            (width, height.div_ceil(BLUR_SEGMENT))
        } else {
            (width.div_ceil(BLUR_SEGMENT), height)
        };
        pass.dispatch_workgroups(x_invocations.div_ceil(8), y_invocations.div_ceil(8), 1);
    }

    pub(crate) fn encode_color_matrix_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        matrix: &[f32; 12],
    ) {
        let params = ColorMatrixUniforms {
            width,
            height,
            _pad0: 0,
            _pad1: 0,
            row0: [matrix[0], matrix[1], matrix[2], matrix[3]],
            row1: [matrix[4], matrix[5], matrix[6], matrix[7]],
            row2: [matrix[8], matrix[9], matrix[10], matrix[11]],
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_color_matrix_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_color_matrix_bg"),
                layout: &self.ctx.compute.bind_group_layout,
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
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_color_matrix"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.ctx.compute.color_matrix_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    /// Copy `texture` to host memory, waiting for the queue to finish. Returns
    /// the image with the time spent waiting for the GPU and the time spent
    /// copying the mapped rows out.
    pub(crate) fn readback_texture(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<(image::RgbaImage, ReadbackTiming), RasterError> {
        let bytes_per_row = align_to_256(width * 4);
        let size = u64::from(bytes_per_row) * u64::from(height);
        // Readbacks block until mapped and unmap before returning, so one
        // buffer of the right size can serve every call. Take it out of the
        // cache while in use so a concurrent caller allocates its own.
        let staging = match self.readback_staging.lock().ok().and_then(|mut c| c.take()) {
            Some((cached_size, buffer)) if cached_size == size => buffer,
            _ => self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compute_readback_buffer"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
        };
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compute_readback_encoder"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::ImageCopyBuffer {
                buffer: &staging,
                layout: wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let wait_start = std::time::Instant::now();
        self.ctx.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| RasterError::Scene(format!("readback channel failed: {e}")))?
            .map_err(|e| RasterError::Scene(format!("readback map failed: {e}")))?;
        let wait_ns = wait_start.elapsed().as_nanos() as u64;
        let copy_start = std::time::Instant::now();
        let mapped = staging.slice(..).get_mapped_range();
        let row_bytes = (width * 4) as usize;
        let total_bytes = row_bytes * height as usize;
        let pixels = if bytes_per_row as usize == row_bytes {
            mapped[..total_bytes].to_vec()
        } else {
            let mut pixels = Vec::with_capacity(total_bytes);
            for row in 0..height {
                let start = (row * bytes_per_row) as usize;
                pixels.extend_from_slice(&mapped[start..start + row_bytes]);
            }
            pixels
        };
        drop(mapped);
        staging.unmap();
        if let Ok(mut cache) = self.readback_staging.lock() {
            *cache = Some((size, staging));
        }
        let timing = ReadbackTiming {
            wait_ns,
            copy_ns: copy_start.elapsed().as_nanos() as u64,
        };
        image::RgbaImage::from_raw(width, height, pixels)
            .map(|image| (image, timing))
            .ok_or_else(|| RasterError::ImageEncode("invalid texture readback".into()))
    }
}

/// Host-side timing of one blocking texture readback.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReadbackTiming {
    /// Waiting for the queue to finish all work submitted before the copy.
    pub(crate) wait_ns: u64,
    /// Copying the mapped rows into the output image.
    pub(crate) copy_ns: u64,
}
