//! Custom GPU / Shadertoy fragment shader runner (WGSL).
//!
//! Provides execution of custom procedural shaders (plasma, raymarching, generative art,
//! noise fields) via `wgpu` with zero browser overhead, with automatic pipeline caching
//! and CPU procedural fallback.

use crate::backend::RasterError;
use crate::scene::SceneNode;
use image::RgbaImage;
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use std::collections::HashSet;
#[cfg(feature = "gpu")]
use std::sync::Arc;
use std::sync::{Mutex, PoisonError};
#[cfg(feature = "gpu")]
use wgpu::util::DeviceExt;

/// Uniform parameters supplied to fragment shaders (WGSL).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "gpu", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct ShaderUniforms {
    /// Render target resolution `[width, height]`.
    pub resolution: [f32; 2],
    /// Elapsed playback time in seconds (equivalent to Shadertoy `iTime`).
    pub time: f32,
    /// Memory alignment padding.
    pub _pad: f32,
    /// 4-component uniform vector for user parameters (equivalent to `iParams`).
    pub params: [f32; 4],
}

/// Wraps WGSL shader snippet into a complete compilable module.
pub fn wrap_wgsl_shader(user_source: &str) -> String {
    let trimmed = user_source.trim();
    if trimmed.contains("@fragment") {
        if trimmed.contains("@vertex") {
            trimmed.to_string()
        } else {
            format!(
                r#"
struct Uniforms {{
    resolution: vec2<f32>,
    time: f32,
    _pad: f32,
    params: vec4<f32>,
}};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VertexOutput {{
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VertexOutput {{
    var pos = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    let p = pos[vid];
    var out: VertexOutput;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}}

{trimmed}
"#
            )
        }
    } else {
        // Wrap pixel expression / body in fs_main
        format!(
            r#"
struct Uniforms {{
    resolution: vec2<f32>,
    time: f32,
    _pad: f32,
    params: vec4<f32>,
}};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VertexOutput {{
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VertexOutput {{
    var pos = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    let p = pos[vid];
    var out: VertexOutput;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {{
    let uv = in.uv;
    let time = u.time;
    let resolution = u.resolution;
    let params = u.params;
    {trimmed}
}}
"#
        )
    }
}

/// The warning a backend raises when it draws the CPU placeholder for a `shader()` node.
pub const SHADER_PLACEHOLDER_WARNING: &str = "shader() WGSL is not run on the CPU, which draws a \
placeholder gradient in its place; only the GPU backend runs it (--backend gpu; library: \
WgpuBackend)";

/// Checks that the source of a `shader()` node compiles into the pipeline the GPU backend builds
/// from it, without needing a GPU.
///
/// Every backend calls this before drawing, so a source is accepted or rejected the same way
/// everywhere. A blank source is accepted: the CPU rasterizer draws its placeholder for it, and
/// the GPU backend rejects it when it builds the pipeline.
///
/// # Errors
///
/// Returns [`RasterError::Scene`] with the parser's or validator's report.
pub fn validate_wgsl_shader(source: &str) -> Result<(), RasterError> {
    if source.trim().is_empty() {
        return Ok(());
    }
    let wgsl = wrap_wgsl_shader(source);
    check_module(&wgsl).map_err(|report| {
        let note = if wgsl == source.trim() {
            ""
        } else {
            " (line numbers count from the start of the module the source is wrapped in)"
        };
        RasterError::Scene(format!("shader does not compile{note}: {report}"))
    })
}

fn check_module(wgsl: &str) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|error| error.emit_to_string(wgsl))?;
    // What a device without optional features offers.
    let info = Validator::new(
        ValidationFlags::all(),
        Capabilities::MULTISAMPLED_SHADING | Capabilities::CUBE_ARRAY_TEXTURES,
    )
    .validate(&module)
    .map_err(|error| error.emit_to_string(wgsl))?;
    check_pipeline_interface(&module, &info)
}

/// The location, type and interpolation of one value a stage reads or writes.
struct Varying {
    location: u32,
    kind: naga::ScalarKind,
    width: u8,
    components: u8,
    interpolation: (Option<naga::Interpolation>, Option<naga::Sampling>),
}

/// Appends the values with a location in a stage argument or result, which may be a struct.
fn varyings(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
    out: &mut Vec<Varying>,
) {
    let inner = &module.types[ty].inner;
    match binding {
        Some(&naga::Binding::Location {
            location,
            interpolation,
            sampling,
            ..
        }) => {
            let (scalar, components) = match *inner {
                naga::TypeInner::Scalar(scalar) => (scalar, 1),
                naga::TypeInner::Vector { size, scalar } => (scalar, size as u8),
                _ => return,
            };
            out.push(Varying {
                location,
                kind: scalar.kind,
                width: scalar.width,
                components,
                interpolation: (interpolation, sampling),
            });
        }
        Some(naga::Binding::BuiltIn(_)) => {}
        None => {
            if let naga::TypeInner::Struct { members, .. } = inner {
                for member in members {
                    varyings(module, member.ty, member.binding.as_ref(), out);
                }
            }
        }
    }
}

/// The checks `wgpu` makes when [`WgpuShaderRunner`] builds its pipeline: entry points `vs_main`
/// and `fs_main`, no vertex buffers, one uniform block at group 0 binding 0 and an RGBA8 target.
fn check_pipeline_interface(module: &naga::Module, info: &ModuleInfo) -> Result<(), String> {
    if module
        .overrides
        .iter()
        .any(|(_, value)| value.init.is_none())
    {
        return Err("an `override` without a default value cannot be set".into());
    }

    let entry_point = |name: &str, stage: naga::ShaderStage| {
        module
            .entry_points
            .iter()
            .position(|entry| entry.name == name && entry.stage == stage)
            .ok_or_else(|| format!("there is no `{name}` {stage:?} entry point").to_lowercase())
    };
    let vertex = entry_point("vs_main", naga::ShaderStage::Vertex)?;
    let fragment = entry_point("fs_main", naga::ShaderStage::Fragment)?;

    let uniform_size = std::mem::size_of::<ShaderUniforms>();
    for index in [vertex, fragment] {
        for (handle, variable) in module.global_variables.iter() {
            let Some(binding) = &variable.binding else {
                continue;
            };
            if info.get_entry_point(index)[handle].is_empty() {
                continue;
            }
            let size = module.types[variable.ty].inner.size(module.to_ctx());
            if (binding.group, binding.binding) != (0, 0)
                || variable.space != naga::AddressSpace::Uniform
                || size as usize > uniform_size
            {
                return Err(format!(
                    "@group({}) @binding({}) is not available: a shader can only read the \
                     {uniform_size}-byte uniform block at @group(0) @binding(0)",
                    binding.group, binding.binding
                ));
            }
        }
    }

    let arguments = |index: usize| {
        let mut values = Vec::new();
        for argument in &module.entry_points[index].function.arguments {
            varyings(module, argument.ty, argument.binding.as_ref(), &mut values);
        }
        values
    };
    let results = |index: usize| {
        let mut values = Vec::new();
        if let Some(result) = &module.entry_points[index].function.result {
            varyings(module, result.ty, result.binding.as_ref(), &mut values);
        }
        values
    };

    if let Some(input) = arguments(vertex).first() {
        return Err(format!(
            "vs_main reads @location({}), but there are no vertex buffers",
            input.location
        ));
    }

    let vertex_outputs = results(vertex);
    for input in arguments(fragment) {
        let provided = vertex_outputs.iter().any(|output| {
            output.location == input.location
                && output.kind == input.kind
                && output.width >= input.width
                && output.components >= input.components
                && output.interpolation == input.interpolation
        });
        if !provided {
            return Err(format!(
                "fs_main reads @location({}), which vs_main does not provide with that type",
                input.location
            ));
        }
    }

    for output in results(fragment) {
        if output.location == 0 && (output.kind, output.components) != (naga::ScalarKind::Float, 4)
        {
            return Err("fs_main must return vec4<f32> at @location(0)".into());
        }
    }
    Ok(())
}

/// How many distinct sources a [`ShaderSourceCheck`] remembers.
const REMEMBERED_SOURCES: usize = 1024;

/// Checks the shader sources of scenes, remembering the ones that compiled so that each is checked
/// once rather than on every frame.
#[derive(Default)]
pub(crate) struct ShaderSourceCheck {
    compiled: Mutex<HashSet<String>>,
}

impl ShaderSourceCheck {
    pub(crate) fn check(&self, nodes: &[SceneNode]) -> Result<(), RasterError> {
        let mut sources = Vec::new();
        crate::scene::collect_shader_sources(nodes, &mut sources);
        for source in sources {
            let known = |compiled: &HashSet<String>| compiled.contains(source);
            if known(&self.compiled.lock().unwrap_or_else(PoisonError::into_inner)) {
                continue;
            }
            validate_wgsl_shader(source)?;
            let mut compiled = self.compiled.lock().unwrap_or_else(PoisonError::into_inner);
            if compiled.len() >= REMEMBERED_SOURCES {
                compiled.clear();
            }
            compiled.insert(source.to_owned());
        }
        Ok(())
    }
}

/// Renders a fast procedural plasma / wave fallback on CPU.
pub fn render_shader_cpu(width: u32, height: u32, time: f32, params: [f32; 4]) -> RgbaImage {
    let w = width.max(1);
    let h = height.max(1);
    let mut img = RgbaImage::new(w, h);
    let p0 = params[0].max(0.1);
    let p1 = params[1].max(0.1);
    let p2 = params[2].max(0.1);

    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let nx = x as f32 / w as f32;
        let ny = y as f32 / h as f32;
        let v1 = (nx * 10.0 + time).sin();
        let v2 = ((ny * 10.0 + time * 1.3).sin() + (nx * ny * 5.0 + time).cos()) * 0.5;
        let r = (((v1 * 0.5 + 0.5) * p0) * 255.0).clamp(0.0, 255.0) as u8;
        let g = (((v2 * 0.5 + 0.5) * p1) * 255.0).clamp(0.0, 255.0) as u8;
        let b = (((((nx + ny) * 5.0 + time * 0.7).sin() * 0.5 + 0.5) * p2) * 255.0)
            .clamp(0.0, 255.0) as u8;
        *pixel = image::Rgba([r, g, b, 255]);
    }
    img
}

#[cfg(feature = "gpu")]
pub struct WgpuShaderRunner {
    device: std::sync::Arc<wgpu::Device>,
    queue: std::sync::Arc<wgpu::Queue>,
    uniform_layout: wgpu::BindGroupLayout,
    pipeline_cache: Mutex<std::collections::HashMap<String, Arc<wgpu::RenderPipeline>>>,
}

#[cfg(feature = "gpu")]
impl WgpuShaderRunner {
    /// Create a new GPU shader runner.
    pub fn new() -> Result<Self, RasterError> {
        pollster::block_on(Self::new_async())
    }

    /// Async constructor for GPU shader runner.
    pub async fn new_async() -> Result<Self, RasterError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
            })
            .await
            .ok_or_else(|| RasterError::Init("No GPU adapter found for ShaderRunner".into()))?;

        let limits = adapter.limits();
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("rust-motion-shader-runner"),
                    required_features: wgpu::Features::empty(),
                    required_limits: limits,
                    memory_hints: Default::default(),
                },
                None,
            )
            .await
            .map_err(|e| RasterError::Init(format!("Failed to create GPU device: {e}")))?;

        Ok(Self::with_device_queue(
            std::sync::Arc::new(device),
            std::sync::Arc::new(queue),
        ))
    }

    /// Construct a shader runner on an existing WGPU device. Sharing the
    /// device is required before shader output can be rendered into a texture
    /// owned by the main scene compositor.
    pub fn from_device(
        device: &std::sync::Arc<wgpu::Device>,
        queue: &std::sync::Arc<wgpu::Queue>,
    ) -> Self {
        Self::with_device_queue(std::sync::Arc::clone(device), std::sync::Arc::clone(queue))
    }

    fn with_device_queue(
        device: std::sync::Arc<wgpu::Device>,
        queue: std::sync::Arc<wgpu::Queue>,
    ) -> Self {
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shader_uniform_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        Self {
            device,
            queue,
            uniform_layout,
            pipeline_cache: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Render a single frame with the custom WGSL shader to an [`RgbaImage`].
    pub fn render(
        &self,
        width: u32,
        height: u32,
        time: f32,
        params: [f32; 4],
        source: &str,
    ) -> Result<RgbaImage, RasterError> {
        // Texture target
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shader_target_tex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shader_encoder"),
            });

        self.record(
            &mut encoder,
            &view,
            width,
            height,
            ShaderRenderParams {
                time,
                params,
                source,
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            },
        )?;

        // Staging buffer readback
        let bytes_per_row = (width * 4 + 255) & !255;
        let buffer_size = (bytes_per_row * height) as wgpu::BufferAddress;
        let staging_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shader_readback_buf"),
            size: buffer_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            wgpu::ImageCopyTexture {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::ImageCopyBuffer {
                buffer: &staging_buf,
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

        self.queue.submit(Some(encoder.finish()));

        let slice = staging_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| RasterError::Scene(format!("GPU channel recv failed: {e}")))?
            .map_err(|e| RasterError::Scene(format!("GPU buffer map failed: {e}")))?;

        let mapped = slice.get_mapped_range();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            let start = (row * bytes_per_row) as usize;
            let end = start + (width * 4) as usize;
            pixels.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        staging_buf.unmap();

        RgbaImage::from_raw(width, height, pixels).ok_or_else(|| {
            RasterError::ImageEncode("Failed to construct RgbaImage from shader output".into())
        })
    }

    /// Record a shader draw directly into an existing RGBA8 render target.
    /// The caller owns submission and may continue the same command encoder
    /// with other scene passes, enabling future zero-readback compositing.
    pub fn render_into(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        params: ShaderRenderParams<'_>,
    ) -> Result<(), RasterError> {
        self.render_into_region(
            encoder,
            target,
            ShaderRenderRegion::full_target(width, height),
            params,
        )
    }

    /// Record a shader into a rectangular viewport of an existing target.
    /// The shader receives the region dimensions and its interpolated UV stays
    /// local to the region, matching the standalone shader render semantics.
    pub fn render_into_region(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        region: ShaderRenderRegion,
        params: ShaderRenderParams<'_>,
    ) -> Result<(), RasterError> {
        let pipeline = self.pipeline(params.source, wgpu::BlendState::ALPHA_BLENDING)?;

        self.draw(encoder, target, &pipeline, region, params);
        Ok(())
    }

    /// Records a draw of the shader over the whole of `target`, which gets the
    /// colours the shader returns, with straight alpha.
    pub(crate) fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        params: ShaderRenderParams<'_>,
    ) -> Result<(), RasterError> {
        let pipeline = self.pipeline(params.source, wgpu::BlendState::REPLACE)?;
        let region = ShaderRenderRegion::full_target(width, height);
        self.draw(encoder, target, &pipeline, region, params);
        Ok(())
    }

    fn pipeline(
        &self,
        source: &str,
        blend: wgpu::BlendState,
    ) -> Result<Arc<wgpu::RenderPipeline>, RasterError> {
        let wgsl = wrap_wgsl_shader(source);
        let cache_key = format!("{blend:?}:{wgsl}");
        // Held while creating, so that only one error scope of this runner is
        // open at a time.
        let mut cache = self
            .pipeline_cache
            .lock()
            .map_err(|_| RasterError::Init("Pipeline cache mutex poisoned".into()))?;
        if let Some(pipeline) = cache.get(&cache_key) {
            return Ok(pipeline.clone());
        }
        self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("custom_shader_module"),
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("custom_shader_layout"),
                bind_group_layouts: &[&self.uniform_layout],
                push_constant_ranges: &[],
            });
        let pipeline = Arc::new(self.device.create_render_pipeline(
            &wgpu::RenderPipelineDescriptor {
                label: Some("custom_shader_pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: "vs_main",
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: "fs_main",
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            },
        ));
        if let Some(error) = pollster::block_on(self.device.pop_error_scope()) {
            return Err(RasterError::Scene(format!(
                "shader does not compile: {error}"
            )));
        }
        cache.insert(cache_key, pipeline.clone());
        Ok(pipeline)
    }

    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        region: ShaderRenderRegion,
        params: ShaderRenderParams<'_>,
    ) {
        let uniforms = ShaderUniforms {
            resolution: [region.width, region.height],
            time: params.time,
            _pad: 0.0,
            params: params.params,
        };
        let uniform_bytes = bytemuck::bytes_of(&uniforms);
        let uniform_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("shader_target_uniforms"),
                contents: uniform_bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shader_target_bind_group"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shader_target_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: params.load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_viewport(
            region.x.clamp(0.0, region.target_width as f32),
            region.y.clamp(0.0, region.target_height as f32),
            region.width.max(1.0).min(region.target_width as f32),
            region.height.max(1.0).min(region.target_height as f32),
            0.0,
            1.0,
        );
        pass.draw(0..6, 0..1);
    }
}

/// Target dimensions and viewport region for a shader draw.
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShaderRenderRegion {
    pub target_width: u32,
    pub target_height: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[cfg(feature = "gpu")]
impl ShaderRenderRegion {
    /// Create a region covering the entire target dimensions.
    pub fn full_target(width: u32, height: u32) -> Self {
        Self {
            target_width: width,
            target_height: height,
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
        }
    }
}

/// Dynamic shader parameters, source code, and load operation.
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy)]
pub struct ShaderRenderParams<'a> {
    pub time: f32,
    pub params: [f32; 4],
    pub source: &'a str,
    pub load: wgpu::LoadOp<wgpu::Color>,
}
