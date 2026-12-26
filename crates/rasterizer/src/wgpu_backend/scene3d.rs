//! The Scene3D pass of the wgpu backend.
//!
//! It draws a [`Scene3DFrame`] in the order documented on [`crate::scene3d::frame`], like the
//! CPU reference rasterizer [`crate::scene3d::raster`]: reverse Z, 4x MSAA resolved into the
//! destination, one shading per pixel, culling per batch and shadow maps in a depth array.
//! `scene3d.wgsl` mirrors the reference vertex stage and shading.
//!
//! Pipelines are created once, on first use. Multisampled attachments and shadow maps are
//! kept between frames, so a frame uploads only its own data and reads nothing back.

use super::context::GpuContext;
use super::types::{RENDER_FORMAT, SAMPLE_COUNT};
use crate::backend::RasterError;
use crate::scene3d::frame::{
    Batch3D, Cull3D, LineVertex, Scene3DFrame, Vertex3D, ViewData, LIGHT_AMBIENT,
    LIGHT_DIRECTIONAL, LIGHT_SPOT, MATERIAL_BLINN, MATERIAL_UNLIT,
};
use crate::scene3d::shading::{DIELECTRIC_F0, SHADOW_NORMAL_OFFSET_TEXELS};
use std::mem::{size_of, size_of_val};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, OnceLock};
use wgpu::util::DeviceExt;

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Distance between the shadow views in the caster uniform buffer: the largest minimum
/// uniform offset alignment a device may require.
const CASTER_STRIDE: usize = 256;
/// Bytes of multisampled attachments kept between frames. The set used last is kept even
/// beyond this, so an 8K viewport (1 GiB) does not allocate every frame.
const ATTACHMENT_BUDGET_BYTES: u64 = 1 << 30;
/// Attachment sets kept between frames, one per viewport size.
const MAX_ATTACHMENT_SETS: usize = 8;

const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
const LINE_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];

/// The WGSL module, with the constants it shares with the reference.
pub(super) fn shader_source() -> String {
    format!(
        "const PI: f32 = {pi:?};\n\
         const DIELECTRIC_F0: f32 = {DIELECTRIC_F0:?};\n\
         const SHADOW_NORMAL_OFFSET_TEXELS: f32 = {SHADOW_NORMAL_OFFSET_TEXELS:?};\n\
         const MATERIAL_UNLIT: u32 = {MATERIAL_UNLIT}u;\n\
         const MATERIAL_BLINN: u32 = {MATERIAL_BLINN}u;\n\
         const LIGHT_AMBIENT: u32 = {LIGHT_AMBIENT}u;\n\
         const LIGHT_DIRECTIONAL: u32 = {LIGHT_DIRECTIONAL}u;\n\
         const LIGHT_SPOT: u32 = {LIGHT_SPOT}u;\n\
         {body}",
        pi = std::f32::consts::PI,
        body = include_str!("scene3d.wgsl"),
    )
}

/// Draws the Scene3D passes of one backend.
#[derive(Default)]
pub(crate) struct GpuScene3D {
    pipelines: OnceLock<Pipelines>,
    pools: Mutex<Pools>,
}

impl GpuScene3D {
    /// Draw `frame` into `target`, a single-sample [`RENDER_FORMAT`] texture of the frame's
    /// size with the render attachment usage.
    pub(crate) fn draw(
        &self,
        ctx: &GpuContext,
        frame: &Scene3DFrame,
        target: &wgpu::TextureView,
    ) -> Result<(), RasterError> {
        let device = &ctx.device;
        if frame.width == 0 || frame.height == 0 {
            return Err(RasterError::Scene("3D viewport has no pixels".into()));
        }
        check_limits(&device.limits(), frame)?;
        let pipelines = self.pipelines.get_or_init(|| Pipelines::new(device));
        let (attachments, shadows) = {
            let mut pools = self
                .pools
                .lock()
                .map_err(|_| RasterError::Init("3D resource pool mutex poisoned".into()))?;
            let attachments = pools.attachments(device, frame.width, frame.height);
            let views = frame.shadow_views.len() as u32;
            let shadows = (views > 0).then(|| pools.shadows(device, frame.shadow_size, views));
            (attachments, shadows)
        };
        let buffers = FrameBuffers::new(device, frame);
        let shadow_array = shadows.as_ref().map_or(&pipelines.no_shadows, |s| &s.array);
        let surfaces = pipelines.surface_group(device, &buffers, shadow_array);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scene3d_encoder"),
        });
        if let Some(shadows) = &shadows {
            encode_shadows(ctx, pipelines, &mut encoder, frame, &buffers, shadows);
        }
        let clear = frame.clear.map(|c| f64::from(c) / 255.0);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene3d_color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &attachments.color,
                    resolve_target: Some(target),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0],
                            g: clear[1],
                            b: clear[2],
                            a: clear[3],
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &attachments.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            for (batches, lines, blend) in [
                (&frame.opaque, &buffers.opaque_lines, false),
                (&frame.transparent, &buffers.transparent_lines, true),
            ] {
                if !batches.is_empty() {
                    pass.set_bind_group(0, &surfaces, &[]);
                    pass.set_vertex_buffer(0, buffers.vertices.slice(..));
                    pass.set_index_buffer(buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                for batch in batches {
                    pass.set_pipeline(pipelines.surface(ctx, batch.cull, batch.mirrored, blend));
                    draw_batch(&mut pass, batch);
                }
                if let Some((buffer, vertices)) = lines {
                    pass.set_pipeline(pipelines.lines(ctx, blend));
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..*vertices, 0..1);
                }
            }
        }
        ctx.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Release the pooled attachments and shadow maps.
    pub(crate) fn clear(&self) {
        if let Ok(mut pools) = self.pools.lock() {
            *pools = Pools::default();
        }
    }
}

/// One depth pass per shadow view, into the layer of the same index.
fn encode_shadows(
    ctx: &GpuContext,
    pipelines: &Pipelines,
    encoder: &mut wgpu::CommandEncoder,
    frame: &Scene3DFrame,
    buffers: &FrameBuffers,
    shadows: &ShadowArray,
) {
    let mut casters = vec![0u8; frame.shadow_views.len() * CASTER_STRIDE];
    for (slot, view) in casters
        .chunks_exact_mut(CASTER_STRIDE)
        .zip(&frame.shadow_views)
    {
        let matrix = bytemuck::bytes_of(&view.view_proj);
        slot[..matrix.len()].copy_from_slice(matrix);
    }
    let casters = ctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene3d_casters"),
            contents: &casters,
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let group = pipelines.caster_group(&ctx.device, buffers, &casters);
    let layers = shadows.layers.iter().take(frame.shadow_views.len());
    for (layer, view) in layers.enumerate() {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene3d_shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipelines.shadow(ctx));
        pass.set_bind_group(0, &group, &[(layer * CASTER_STRIDE) as u32]);
        pass.set_vertex_buffer(0, buffers.vertices.slice(..));
        pass.set_index_buffer(buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
        for batch in frame.opaque.iter().filter(|batch| batch.casts_shadow) {
            draw_batch(&mut pass, batch);
        }
    }
}

fn draw_batch(pass: &mut wgpu::RenderPass<'_>, batch: &Batch3D) {
    pass.draw_indexed(
        batch.first_index..batch.first_index + batch.index_count,
        0,
        batch.first_instance..batch.first_instance + batch.instance_count,
    );
}

/// A viewport or frame data larger than the device supports is an error rather than a device
/// panic.
fn check_limits(limits: &wgpu::Limits, frame: &Scene3DFrame) -> Result<(), RasterError> {
    let side = limits.max_texture_dimension_2d;
    if frame.width > side || frame.height > side {
        return Err(RasterError::Scene(format!(
            "3D viewport of {}x{} pixels exceeds the GPU texture limit of {side}",
            frame.width, frame.height
        )));
    }
    let buffer = limits.max_buffer_size;
    let storage = buffer.min(u64::from(limits.max_storage_buffer_binding_size));
    for (what, bytes, max) in [
        ("vertex", size_of_val(frame.vertices.as_slice()), buffer),
        ("index", size_of_val(frame.indices.as_slice()), buffer),
        ("instance", size_of_val(frame.instances.as_slice()), storage),
        ("material", size_of_val(frame.materials.as_slice()), storage),
        ("light", size_of_val(frame.lights.as_slice()), storage),
        ("line", size_of_val(frame.opaque_lines.as_slice()), buffer),
        (
            "line",
            size_of_val(frame.transparent_lines.as_slice()),
            buffer,
        ),
    ] {
        if bytes as u64 > max {
            return Err(RasterError::Scene(format!(
                "3D {what} data of {bytes} bytes exceeds the GPU buffer limit of {max} bytes"
            )));
        }
    }
    Ok(())
}

fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

/// The data of one frame on the device.
struct FrameBuffers {
    view: wgpu::Buffer,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    instances: wgpu::Buffer,
    materials: wgpu::Buffer,
    lights: wgpu::Buffer,
    shadow_views: wgpu::Buffer,
    /// Line vertex buffers and their vertex counts, when there are lines.
    opaque_lines: Option<(wgpu::Buffer, u32)>,
    transparent_lines: Option<(wgpu::Buffer, u32)>,
}

impl FrameBuffers {
    fn new(device: &wgpu::Device, frame: &Scene3DFrame) -> Self {
        use wgpu::BufferUsages as Usage;
        let lines = |label, data: &[LineVertex]| {
            (!data.is_empty()).then(|| {
                let buffer = upload(device, label, data, Usage::VERTEX);
                (buffer, data.len() as u32)
            })
        };
        Self {
            view: upload(
                device,
                "scene3d_view",
                std::slice::from_ref(&frame.view),
                Usage::UNIFORM,
            ),
            vertices: upload(device, "scene3d_vertices", &frame.vertices, Usage::VERTEX),
            indices: upload(device, "scene3d_indices", &frame.indices, Usage::INDEX),
            instances: upload(
                device,
                "scene3d_instances",
                &frame.instances,
                Usage::STORAGE,
            ),
            materials: upload(
                device,
                "scene3d_materials",
                &frame.materials,
                Usage::STORAGE,
            ),
            lights: upload(device, "scene3d_lights", &frame.lights, Usage::STORAGE),
            shadow_views: upload(
                device,
                "scene3d_shadow_views",
                &frame.shadow_views,
                Usage::STORAGE,
            ),
            opaque_lines: lines("scene3d_opaque_lines", &frame.opaque_lines),
            transparent_lines: lines("scene3d_transparent_lines", &frame.transparent_lines),
        }
    }
}

/// A buffer holding `data`, or one zeroed element when it is empty: bindings and buffer
/// slices cannot be empty.
fn upload<T: bytemuck::Pod>(
    device: &wgpu::Device,
    label: &str,
    data: &[T],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let placeholder = [<T as bytemuck::Zeroable>::zeroed()];
    let data = if data.is_empty() {
        &placeholder[..]
    } else {
        data
    };
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(data),
        usage,
    })
}

// ---------------------------------------------------------------------------
// Pipelines
// ---------------------------------------------------------------------------

struct Pipelines {
    module: wgpu::ShaderModule,
    surface_bindings: wgpu::BindGroupLayout,
    caster_bindings: wgpu::BindGroupLayout,
    surface_layout: wgpu::PipelineLayout,
    caster_layout: wgpu::PipelineLayout,
    line_layout: wgpu::PipelineLayout,
    /// One per culling mode, winding and blending, see [`Pipelines::surface`].
    surfaces: [OnceLock<wgpu::RenderPipeline>; 12],
    lines: [OnceLock<wgpu::RenderPipeline>; 2],
    shadow: OnceLock<wgpu::RenderPipeline>,
    /// Bound as the shadow maps of a frame without shadows.
    no_shadows: wgpu::TextureView,
}

/// The state that differs between the render pipelines.
struct PipelineState<'a> {
    label: &'a str,
    layout: &'a wgpu::PipelineLayout,
    vertex_entry: &'a str,
    vertex_buffer: wgpu::VertexBufferLayout<'a>,
    /// Fragment entry point and blending; `None` draws depth only.
    fragment: Option<(&'a str, Option<wgpu::BlendState>)>,
    cull_mode: Option<wgpu::Face>,
    front_face: wgpu::FrontFace,
    depth_write: bool,
    depth_compare: wgpu::CompareFunction,
    samples: u32,
}

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: size_of::<Vertex3D>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    }
}

fn line_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: size_of::<LineVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &LINE_ATTRIBUTES,
    }
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene3d_shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });
        let buffer =
            |binding, visibility, ty, has_dynamic_offset, size: usize| wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty,
                    has_dynamic_offset,
                    min_binding_size: NonZeroU64::new(size as u64),
                },
                count: None,
            };
        let read_only = wgpu::BufferBindingType::Storage { read_only: true };
        let uniform = wgpu::BufferBindingType::Uniform;
        let vertex = wgpu::ShaderStages::VERTEX;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let surface_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene3d_surface_bgl"),
            entries: &[
                buffer(0, vertex | fragment, uniform, false, size_of::<ViewData>()),
                buffer(1, vertex, read_only, false, 0),
                buffer(2, fragment, read_only, false, 0),
                buffer(3, fragment, read_only, false, 0),
                buffer(4, fragment, read_only, false, 0),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: fragment,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let caster_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene3d_caster_bgl"),
            entries: &[
                buffer(1, vertex, read_only, false, 0),
                buffer(6, vertex, uniform, true, size_of::<[[f32; 4]; 4]>()),
            ],
        });
        let layout = |label, groups: &[&wgpu::BindGroupLayout]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                push_constant_ranges: &[],
            })
        };
        let surface_layout = layout("scene3d_surface_layout", &[&surface_bindings]);
        let caster_layout = layout("scene3d_caster_layout", &[&caster_bindings]);
        let line_layout = layout("scene3d_line_layout", &[]);
        let no_shadows = ShadowArray::new(device, 1, 1).array;
        Self {
            module,
            surface_bindings,
            caster_bindings,
            surface_layout,
            caster_layout,
            line_layout,
            surfaces: std::array::from_fn(|_| OnceLock::new()),
            lines: std::array::from_fn(|_| OnceLock::new()),
            shadow: OnceLock::new(),
            no_shadows,
        }
    }

    fn surface_group(
        &self,
        device: &wgpu::Device,
        buffers: &FrameBuffers,
        shadows: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d_surface_bg"),
            layout: &self.surface_bindings,
            entries: &[
                entry(0, &buffers.view),
                entry(1, &buffers.instances),
                entry(2, &buffers.materials),
                entry(3, &buffers.lights),
                entry(4, &buffers.shadow_views),
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(shadows),
                },
            ],
        })
    }

    fn caster_group(
        &self,
        device: &wgpu::Device,
        buffers: &FrameBuffers,
        casters: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d_caster_bg"),
            layout: &self.caster_bindings,
            entries: &[
                entry(1, &buffers.instances),
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: casters,
                        offset: 0,
                        size: NonZeroU64::new(size_of::<[[f32; 4]; 4]>() as u64),
                    }),
                },
            ],
        })
    }

    fn surface(
        &self,
        ctx: &GpuContext,
        cull: Cull3D,
        mirrored: bool,
        blend: bool,
    ) -> &wgpu::RenderPipeline {
        let (culled, cull_mode) = match cull {
            Cull3D::None => (0, None),
            Cull3D::Back => (1, Some(wgpu::Face::Back)),
            Cull3D::Front => (2, Some(wgpu::Face::Front)),
        };
        let index = culled * 4 + usize::from(mirrored) * 2 + usize::from(blend);
        self.surfaces[index].get_or_init(|| {
            self.create(
                ctx,
                PipelineState {
                    label: "scene3d_surface",
                    layout: &self.surface_layout,
                    vertex_entry: "vs_surface",
                    vertex_buffer: vertex_layout(),
                    fragment: Some((
                        "fs_surface",
                        blend.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    )),
                    cull_mode,
                    front_face: if mirrored {
                        wgpu::FrontFace::Cw
                    } else {
                        wgpu::FrontFace::Ccw
                    },
                    depth_write: !blend,
                    depth_compare: wgpu::CompareFunction::Greater,
                    samples: SAMPLE_COUNT,
                },
            )
        })
    }

    fn lines(&self, ctx: &GpuContext, blend: bool) -> &wgpu::RenderPipeline {
        self.lines[usize::from(blend)].get_or_init(|| {
            self.create(
                ctx,
                PipelineState {
                    label: "scene3d_lines",
                    layout: &self.line_layout,
                    vertex_entry: "vs_line",
                    vertex_buffer: line_layout(),
                    fragment: Some((
                        "fs_line",
                        blend.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    )),
                    cull_mode: None,
                    front_face: wgpu::FrontFace::Ccw,
                    depth_write: !blend,
                    depth_compare: wgpu::CompareFunction::GreaterEqual,
                    samples: SAMPLE_COUNT,
                },
            )
        })
    }

    fn shadow(&self, ctx: &GpuContext) -> &wgpu::RenderPipeline {
        self.shadow.get_or_init(|| {
            self.create(
                ctx,
                PipelineState {
                    label: "scene3d_shadow",
                    layout: &self.caster_layout,
                    vertex_entry: "vs_shadow",
                    vertex_buffer: vertex_layout(),
                    fragment: None,
                    cull_mode: None,
                    front_face: wgpu::FrontFace::Ccw,
                    depth_write: true,
                    depth_compare: wgpu::CompareFunction::Greater,
                    samples: 1,
                },
            )
        })
    }

    fn create(&self, ctx: &GpuContext, state: PipelineState<'_>) -> wgpu::RenderPipeline {
        let targets = [state.fragment.map(|(_, blend)| wgpu::ColorTargetState {
            format: RENDER_FORMAT,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })];
        ctx.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(state.label),
                layout: Some(state.layout),
                vertex: wgpu::VertexState {
                    module: &self.module,
                    entry_point: state.vertex_entry,
                    buffers: std::slice::from_ref(&state.vertex_buffer),
                    compilation_options: Default::default(),
                },
                fragment: state.fragment.map(|(entry_point, _)| wgpu::FragmentState {
                    module: &self.module,
                    entry_point,
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: state.cull_mode,
                    front_face: state.front_face,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: state.depth_write,
                    depth_compare: state.depth_compare,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: state.samples,
                    ..Default::default()
                },
                multiview: None,
                cache: ctx.pipeline_cache(),
            })
    }
}

// ---------------------------------------------------------------------------
// Pooled targets
// ---------------------------------------------------------------------------

/// Attachments and shadow maps kept between frames. Frames of one size share them: each
/// frame clears, draws and resolves in one command buffer, and submissions run in order.
#[derive(Default)]
struct Pools {
    /// Most recently used last.
    attachments: Vec<Arc<Attachments>>,
    /// At most one per map size.
    shadows: Vec<Arc<ShadowArray>>,
}

impl Pools {
    fn attachments(&mut self, device: &wgpu::Device, width: u32, height: u32) -> Arc<Attachments> {
        let found = self
            .attachments
            .iter()
            .position(|a| (a.width, a.height) == (width, height));
        let set = match found {
            Some(index) => self.attachments.remove(index),
            None => Arc::new(Attachments::new(device, width, height)),
        };
        self.attachments.push(Arc::clone(&set));
        while self.attachments.len() > 1
            && (self.attachments.len() > MAX_ATTACHMENT_SETS
                || self.attachments.iter().map(|a| a.bytes()).sum::<u64>()
                    > ATTACHMENT_BUDGET_BYTES)
        {
            self.attachments.remove(0);
        }
        set
    }

    fn shadows(&mut self, device: &wgpu::Device, size: u32, layers: u32) -> Arc<ShadowArray> {
        if let Some(index) = self.shadows.iter().position(|s| s.size == size) {
            if self.shadows[index].layers.len() as u32 >= layers {
                return Arc::clone(&self.shadows[index]);
            }
            self.shadows.remove(index);
        }
        let array = Arc::new(ShadowArray::new(device, size, layers));
        self.shadows.push(Arc::clone(&array));
        array
    }
}

/// The multisampled colour and depth attachments of one viewport size.
struct Attachments {
    width: u32,
    height: u32,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}

impl Attachments {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let view = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: SAMPLE_COUNT,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            width,
            height,
            color: view("scene3d_msaa_color", RENDER_FORMAT),
            depth: view("scene3d_msaa_depth", DEPTH_FORMAT),
        }
    }

    fn bytes(&self) -> u64 {
        // Four bytes per sample of colour and of depth.
        u64::from(self.width) * u64::from(self.height) * u64::from(SAMPLE_COUNT) * 8
    }
}

/// Square depth maps, one array layer per shadow view.
struct ShadowArray {
    size: u32,
    /// All layers, for sampling.
    array: wgpu::TextureView,
    /// Each layer, for rendering.
    layers: Vec<wgpu::TextureView>,
}

impl ShadowArray {
    fn new(device: &wgpu::Device, size: u32, layers: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene3d_shadow_maps"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let array = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layers = (0..layers)
            .map(|layer| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            size,
            array,
            layers,
        }
    }
}
