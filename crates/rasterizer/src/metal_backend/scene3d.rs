//! Native Metal drawing of `Scene3D` viewports.
//!
//! [`MetalScene3d`] draws the [`Scene3DFrame`] that [`prepare`] builds, in the order
//! documented on [`crate::scene3d::frame`], so that its images can be compared with the CPU
//! reference ([`crate::scene3d::raster`]) pixel by pixel:
//!
//! - one depth-only pass per shadow view, into one layer of a `Depth32Float` array;
//! - one 4× MSAA colour pass that resolves straight into the destination texture. The colour
//!   and depth samples are memoryless where the GPU supports it, so they never leave tile
//!   memory, except in very dense passes (see [`MAX_MEMORYLESS_TRIANGLES`]). Metal's default
//!   4× sample positions are the ones of the CPU rasterizer.
//!
//! Pipeline states are built on first use and kept with the executor; render targets are
//! reused by size.

use std::sync::{Mutex, OnceLock, PoisonError};

use metal::objc::rc::autoreleasepool;
use metal::{
    Buffer, CommandBufferRef, CompileOptions, DepthStencilDescriptor, DepthStencilState, Device,
    LibraryRef, MTLBlendFactor, MTLBlendOperation, MTLClearColor, MTLCompareFunction, MTLCullMode,
    MTLGPUFamily, MTLIndexType, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType,
    MTLResourceOptions, MTLStorageMode, MTLStoreAction, MTLTextureType, MTLTextureUsage,
    MTLWinding, RenderCommandEncoderRef, RenderPassDescriptor, RenderPipelineDescriptor,
    RenderPipelineState, Texture, TextureDescriptor, TextureRef,
};

use crate::scene3d::frame::{
    Batch3D, Cull3D, LineVertex, Scene3DFrame, Viewport3D, LIGHT_AMBIENT, LIGHT_DIRECTIONAL,
    LIGHT_SPOT, MATERIAL_BLINN, MATERIAL_UNLIT,
};
use crate::scene3d::prepare::prepare;
use crate::scene3d::shading::{DIELECTRIC_F0, SHADOW_NORMAL_OFFSET_TEXELS};
use crate::scene3d::Scene3D;

const SHADER: &str = include_str!("scene3d.metal");
const COLOR_FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA8Unorm;
const DEPTH_FORMAT: MTLPixelFormat = MTLPixelFormat::Depth32Float;
const SAMPLE_COUNT: u64 = 4;
/// Sizes of MSAA targets kept when they live in tile memory and cost next to nothing.
const POOLED_MEMORYLESS_SIZES: usize = 8;
/// The same when they are real allocations.
const POOLED_PRIVATE_SIZES: usize = 2;
/// Most triangles drawn into memoryless targets. A denser pass can fill the tiler's parameter
/// buffer, and the GPU can only split a pass whose targets are backed by memory; without that
/// the command buffer fails (`OutOfMemoryForParameterBuffer`). On an M4 Pro, 23.5 million
/// triangles still drew memoryless and 98 million failed; the margin is for smaller GPUs.
const MAX_MEMORYLESS_TRIANGLES: u64 = 2_000_000;

/// The largest texture side of Mac and recent Apple GPUs.
pub(super) const MAX_DIMENSION: u32 = 16_384;

/// Metal state of the Scene3D pass, owned by the executor.
#[derive(Default)]
pub(super) struct MetalScene3d {
    state: OnceLock<Result<State, String>>,
    targets: Mutex<Targets>,
}

impl MetalScene3d {
    /// Encode the crop of `viewport` into `cmd`, drawing into `target`, which has the size of
    /// the crop. The image is complete once `cmd` has run.
    pub(super) fn encode(
        &self,
        device: &Device,
        cmd: &CommandBufferRef,
        target: &TextureRef,
        scene: &Scene3D,
        viewport: &Viewport3D,
    ) -> Result<(), String> {
        self.encode_frame(device, cmd, target, &prepare(scene, viewport))
    }

    fn encode_frame(
        &self,
        device: &Device,
        cmd: &CommandBufferRef,
        target: &TextureRef,
        frame: &Scene3DFrame,
    ) -> Result<(), String> {
        let size = [frame.width, frame.height];
        if size.iter().any(|&side| side > MAX_DIMENSION) {
            return Err(format!(
                "3D viewport of {}x{} pixels exceeds the Metal texture limit of {MAX_DIMENSION}",
                frame.width, frame.height
            ));
        }
        if size.contains(&0)
            || [target.width(), target.height()] != size.map(u64::from)
            || target.pixel_format() != COLOR_FORMAT
        {
            return Err("3D viewport does not match its target".into());
        }
        let state = match self.state.get_or_init(|| State::new(device)) {
            Ok(state) => state,
            Err(reason) => return Err(reason.clone()),
        };
        // Encoders and pass descriptors are autoreleased, and render threads have no pool.
        autoreleasepool(|| {
            let data = FrameBuffers::new(device, frame);
            let shadow_maps = if frame.shadow_views.is_empty() {
                state.no_shadow_maps.clone()
            } else {
                let layers = frame.shadow_views.len() as u32;
                let maps = self.shadow_maps(device, frame.shadow_size, layers);
                encode_shadows(state, cmd, &maps, frame, &data);
                maps
            };
            let memoryless = state.memoryless && triangles(frame) <= state.max_memoryless_triangles;
            let msaa = self.msaa_targets(device, memoryless, size);
            encode_color(state, cmd, &msaa, target, &shadow_maps, frame, &data);
        });
        Ok(())
    }

    /// MSAA colour and depth of `size`.
    fn msaa_targets(&self, device: &Device, memoryless: bool, size: [u32; 2]) -> Msaa {
        let mut targets = self.targets.lock().unwrap_or_else(PoisonError::into_inner);
        let pool = &mut targets.msaa;
        // Least recently used first. A command buffer keeps the textures it uses alive, so
        // dropping them here is safe at any time.
        let same_kind = |msaa: &Msaa| msaa.memoryless == memoryless;
        let found = pool
            .iter()
            .position(|msaa| msaa.size == size && same_kind(msaa));
        let msaa = match found {
            Some(index) => pool.remove(index),
            None => {
                let capacity = if memoryless {
                    POOLED_MEMORYLESS_SIZES
                } else {
                    POOLED_PRIVATE_SIZES
                };
                if pool.iter().filter(|msaa| same_kind(msaa)).count() >= capacity {
                    if let Some(oldest) = pool.iter().position(same_kind) {
                        pool.remove(oldest);
                    }
                }
                Msaa::new(device, size, memoryless)
            }
        };
        pool.push(msaa.clone());
        msaa
    }

    /// A shadow depth array of `side × side` texels and at least `layers` layers.
    ///
    /// Viewports share one array: each writes its layers before reading them, and Metal
    /// tracks the hazard between passes and between command buffers of one queue.
    fn shadow_maps(&self, device: &Device, side: u32, layers: u32) -> Texture {
        let mut targets = self.targets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(array) = targets
            .shadows
            .iter()
            .find(|array| array.side == side && array.layers >= layers)
        {
            return array.texture.clone();
        }
        // `prepare` uses two side lengths, so the pool stays at two entries at most.
        targets.shadows.retain(|array| array.side != side);
        let texture = shadow_array(device, side, layers);
        targets.shadows.push(ShadowArray {
            side,
            layers,
            texture: texture.clone(),
        });
        texture
    }
}

/// Render targets reused across viewports and frames.
#[derive(Default)]
struct Targets {
    msaa: Vec<Msaa>,
    shadows: Vec<ShadowArray>,
}

#[derive(Clone)]
struct Msaa {
    size: [u32; 2],
    memoryless: bool,
    color: Texture,
    depth: Texture,
}

impl Msaa {
    fn new(device: &Device, size: [u32; 2], memoryless: bool) -> Self {
        let storage = if memoryless {
            MTLStorageMode::Memoryless
        } else {
            MTLStorageMode::Private
        };
        let target = |format| {
            let desc = descriptor(MTLTextureType::D2Multisample, format, size, storage);
            desc.set_sample_count(SAMPLE_COUNT);
            device.new_texture(&desc)
        };
        Self {
            size,
            memoryless,
            color: target(COLOR_FORMAT),
            depth: target(DEPTH_FORMAT),
        }
    }
}

struct ShadowArray {
    side: u32,
    layers: u32,
    texture: Texture,
}

fn shadow_array(device: &Device, side: u32, layers: u32) -> Texture {
    let desc = descriptor(
        MTLTextureType::D2Array,
        DEPTH_FORMAT,
        [side, side],
        MTLStorageMode::Private,
    );
    desc.set_array_length(u64::from(layers));
    desc.set_usage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    device.new_texture(&desc)
}

/// A render target descriptor of `size`.
fn descriptor(
    texture_type: MTLTextureType,
    format: MTLPixelFormat,
    size: [u32; 2],
    storage: MTLStorageMode,
) -> TextureDescriptor {
    let desc = TextureDescriptor::new();
    desc.set_texture_type(texture_type);
    desc.set_pixel_format(format);
    desc.set_width(u64::from(size[0]));
    desc.set_height(u64::from(size[1]));
    desc.set_storage_mode(storage);
    desc.set_usage(MTLTextureUsage::RenderTarget);
    desc
}

/// Triangles the colour pass submits.
fn triangles(frame: &Scene3DFrame) -> u64 {
    let surfaces: u64 = frame
        .opaque
        .iter()
        .chain(&frame.transparent)
        .map(|batch| u64::from(batch.index_count / 3) * u64::from(batch.instance_count))
        .sum();
    surfaces + (frame.opaque_lines.len() + frame.transparent_lines.len()) as u64 / 3
}

/// The pipelines and fixed state of the pass.
struct State {
    surface: RenderPipelineState,
    surface_blend: RenderPipelineState,
    line: RenderPipelineState,
    line_blend: RenderPipelineState,
    shadow: RenderPipelineState,
    /// `>` and write: opaque surfaces and shadow maps.
    depth_surface: DepthStencilState,
    /// `>` without write: transparent surfaces.
    depth_surface_blend: DepthStencilState,
    /// `>=` and write: opaque lines.
    depth_line: DepthStencilState,
    /// `>=` without write: transparent lines.
    depth_line_blend: DepthStencilState,
    /// Bound when a frame has no shadow views; no light reads it then.
    no_shadow_maps: Texture,
    /// MSAA samples can stay in tile memory.
    memoryless: bool,
    /// Most triangles a pass draws into memoryless targets.
    max_memoryless_triangles: u64,
}

impl State {
    fn new(device: &Device) -> Result<Self, String> {
        let library = device
            .new_library_with_source(&shader_source(), &CompileOptions::new())
            .map_err(|e| format!("Metal Scene3D shader compile error: {e}"))?;
        let surface = |label, blend| {
            let fragment = Some("fs_surface");
            pipeline(device, &library, label, "vs_surface", fragment, blend)
        };
        let line = |label, blend| {
            let fragment = Some("fs_line");
            pipeline(device, &library, label, "vs_line", fragment, blend)
        };
        let depth = |compare, write| {
            let desc = DepthStencilDescriptor::new();
            desc.set_depth_compare_function(compare);
            desc.set_depth_write_enabled(write);
            device.new_depth_stencil_state(&desc)
        };
        Ok(Self {
            surface: surface("scene3d_surface", false)?,
            surface_blend: surface("scene3d_surface_blend", true)?,
            line: line("scene3d_line", false)?,
            line_blend: line("scene3d_line_blend", true)?,
            shadow: pipeline(device, &library, "scene3d_shadow", "vs_shadow", None, false)?,
            depth_surface: depth(MTLCompareFunction::Greater, true),
            depth_surface_blend: depth(MTLCompareFunction::Greater, false),
            depth_line: depth(MTLCompareFunction::GreaterEqual, true),
            depth_line_blend: depth(MTLCompareFunction::GreaterEqual, false),
            no_shadow_maps: shadow_array(device, 1, 1),
            memoryless: device.supports_family(MTLGPUFamily::Apple1),
            max_memoryless_triangles: MAX_MEMORYLESS_TRIANGLES,
        })
    }
}

/// The shader source, with the constants of the reference renderer prepended.
fn shader_source() -> String {
    format!(
        "#define MATERIAL_UNLIT {MATERIAL_UNLIT}u\n\
         #define MATERIAL_BLINN {MATERIAL_BLINN}u\n\
         #define LIGHT_AMBIENT {LIGHT_AMBIENT}u\n\
         #define LIGHT_DIRECTIONAL {LIGHT_DIRECTIONAL}u\n\
         #define LIGHT_SPOT {LIGHT_SPOT}u\n\
         #define DIELECTRIC_F0 {DIELECTRIC_F0:?}f\n\
         #define SHADOW_NORMAL_OFFSET_TEXELS {SHADOW_NORMAL_OFFSET_TEXELS:?}f\n\
         #define PI_F {pi:?}f\n\
         #line 1\n\
         {SHADER}",
        pi = std::f32::consts::PI,
    )
}

/// A pipeline drawing into the MSAA targets, or depth only without a fragment function.
fn pipeline(
    device: &Device,
    library: &LibraryRef,
    label: &str,
    vertex: &str,
    fragment: Option<&str>,
    blend: bool,
) -> Result<RenderPipelineState, String> {
    let function = |name: &str| {
        library
            .get_function(name, None)
            .map_err(|e| format!("missing Metal function '{name}': {e}"))
    };
    let desc = RenderPipelineDescriptor::new();
    desc.set_label(label);
    let vertex = function(vertex)?;
    desc.set_vertex_function(Some(&vertex));
    desc.set_depth_attachment_pixel_format(DEPTH_FORMAT);
    if let Some(fragment) = fragment {
        let fragment = function(fragment)?;
        desc.set_fragment_function(Some(&fragment));
        desc.set_raster_sample_count(SAMPLE_COUNT);
        let color = desc
            .color_attachments()
            .object_at(0)
            .expect("color attachment 0");
        color.set_pixel_format(COLOR_FORMAT);
        if blend {
            // Premultiplied source-over.
            color.set_blending_enabled(true);
            color.set_rgb_blend_operation(MTLBlendOperation::Add);
            color.set_alpha_blend_operation(MTLBlendOperation::Add);
            color.set_source_rgb_blend_factor(MTLBlendFactor::One);
            color.set_source_alpha_blend_factor(MTLBlendFactor::One);
            color.set_destination_rgb_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
            color.set_destination_alpha_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
        }
    }
    device
        .new_render_pipeline_state(&desc)
        .map_err(|e| format!("Metal pipeline '{label}' failed: {e}"))
}

/// The frame's draw data in shared memory.
struct FrameBuffers {
    vertices: Buffer,
    indices: Buffer,
    instances: Buffer,
    materials: Buffer,
    lights: Buffer,
    shadow_views: Buffer,
    opaque_lines: Option<(Buffer, u64)>,
    transparent_lines: Option<(Buffer, u64)>,
}

impl FrameBuffers {
    fn new(device: &Device, frame: &Scene3DFrame) -> Self {
        let lines = |vertices: &[LineVertex]| {
            (!vertices.is_empty()).then(|| (buffer(device, vertices), vertices.len() as u64))
        };
        Self {
            vertices: buffer(device, &frame.vertices),
            indices: buffer(device, &frame.indices),
            instances: buffer(device, &frame.instances),
            materials: buffer(device, &frame.materials),
            lights: buffer(device, &frame.lights),
            shadow_views: buffer(device, &frame.shadow_views),
            opaque_lines: lines(&frame.opaque_lines),
            transparent_lines: lines(&frame.transparent_lines),
        }
    }

    fn bind_geometry(&self, encoder: &RenderCommandEncoderRef) {
        encoder.set_vertex_buffer(0, Some(&self.vertices), 0);
        encoder.set_vertex_buffer(1, Some(&self.instances), 0);
    }

    fn draw(&self, encoder: &RenderCommandEncoderRef, batch: &Batch3D) {
        if batch.index_count == 0 || batch.instance_count == 0 {
            return;
        }
        encoder.draw_indexed_primitives_instanced_base_instance(
            MTLPrimitiveType::Triangle,
            u64::from(batch.index_count),
            MTLIndexType::UInt32,
            &self.indices,
            u64::from(batch.first_index) * std::mem::size_of::<u32>() as u64,
            u64::from(batch.instance_count),
            0,
            u64::from(batch.first_instance),
        );
    }
}

/// A shared-memory copy of `data`. Metal rejects empty buffers and unbound arguments, so an
/// empty slice becomes one zeroed element that nothing reads.
fn buffer<T: bytemuck::Pod>(device: &Device, data: &[T]) -> Buffer {
    let zero = [T::zeroed()];
    let data = if data.is_empty() { &zero[..] } else { data };
    let bytes: &[u8] = bytemuck::cast_slice(data);
    device.new_buffer_with_data(
        bytes.as_ptr().cast(),
        bytes.len() as u64,
        MTLResourceOptions::StorageModeShared,
    )
}

fn vertex_value<T: bytemuck::Pod>(encoder: &RenderCommandEncoderRef, index: u64, value: &T) {
    let bytes = bytemuck::bytes_of(value);
    encoder.set_vertex_bytes(index, bytes.len() as u64, bytes.as_ptr().cast());
}

/// One depth pass per shadow view: every opaque shadow caster, without culling.
fn encode_shadows(
    state: &State,
    cmd: &CommandBufferRef,
    maps: &TextureRef,
    frame: &Scene3DFrame,
    data: &FrameBuffers,
) {
    for (layer, view) in frame.shadow_views.iter().enumerate() {
        let pass = RenderPassDescriptor::new();
        let depth = pass.depth_attachment().expect("depth attachment");
        depth.set_texture(Some(maps));
        depth.set_slice(layer as u64);
        depth.set_load_action(MTLLoadAction::Clear);
        depth.set_clear_depth(0.0);
        depth.set_store_action(MTLStoreAction::Store);

        let encoder = cmd.new_render_command_encoder(pass);
        encoder.set_render_pipeline_state(&state.shadow);
        encoder.set_depth_stencil_state(&state.depth_surface);
        encoder.set_cull_mode(MTLCullMode::None);
        data.bind_geometry(encoder);
        vertex_value(encoder, 2, &view.view_proj);
        for batch in frame.opaque.iter().filter(|batch| batch.casts_shadow) {
            data.draw(encoder, batch);
        }
        encoder.end_encoding();
    }
}

/// The colour pass, in the drawing order of the frame, resolved into `target`.
fn encode_color(
    state: &State,
    cmd: &CommandBufferRef,
    msaa: &Msaa,
    target: &TextureRef,
    shadow_maps: &TextureRef,
    frame: &Scene3DFrame,
    data: &FrameBuffers,
) {
    let pass = RenderPassDescriptor::new();
    let color = pass
        .color_attachments()
        .object_at(0)
        .expect("color attachment 0");
    color.set_texture(Some(&msaa.color));
    color.set_resolve_texture(Some(target));
    color.set_load_action(MTLLoadAction::Clear);
    let [r, g, b, a] = frame.clear.map(|v| f64::from(v) / 255.0);
    color.set_clear_color(MTLClearColor::new(r, g, b, a));
    color.set_store_action(MTLStoreAction::MultisampleResolve);
    let depth = pass.depth_attachment().expect("depth attachment");
    depth.set_texture(Some(&msaa.depth));
    depth.set_load_action(MTLLoadAction::Clear);
    depth.set_clear_depth(0.0);
    depth.set_store_action(MTLStoreAction::DontCare);

    let encoder = cmd.new_render_command_encoder(pass);
    data.bind_geometry(encoder);
    vertex_value(encoder, 2, &frame.view);
    let view = bytemuck::bytes_of(&frame.view);
    encoder.set_fragment_bytes(0, view.len() as u64, view.as_ptr().cast());
    encoder.set_fragment_buffer(1, Some(&data.materials), 0);
    encoder.set_fragment_buffer(2, Some(&data.lights), 0);
    encoder.set_fragment_buffer(3, Some(&data.shadow_views), 0);
    encoder.set_fragment_texture(0, Some(shadow_maps));

    let surfaces = |pipeline, depth, batches: &[Batch3D]| {
        if batches.is_empty() {
            return;
        }
        encoder.set_render_pipeline_state(pipeline);
        encoder.set_depth_stencil_state(depth);
        for batch in batches {
            // Front faces are counter-clockwise unless the instances mirror; Metal's
            // default is clockwise.
            encoder.set_front_facing_winding(if batch.mirrored {
                MTLWinding::Clockwise
            } else {
                MTLWinding::CounterClockwise
            });
            encoder.set_cull_mode(match batch.cull {
                Cull3D::None => MTLCullMode::None,
                Cull3D::Back => MTLCullMode::Back,
                Cull3D::Front => MTLCullMode::Front,
            });
            data.draw(encoder, batch);
        }
    };
    let lines = |pipeline, depth, buffer: &Option<(Buffer, u64)>| {
        let Some((buffer, vertices)) = buffer else {
            return;
        };
        encoder.set_render_pipeline_state(pipeline);
        encoder.set_depth_stencil_state(depth);
        encoder.set_cull_mode(MTLCullMode::None);
        encoder.set_vertex_buffer(3, Some(buffer), 0);
        encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, *vertices);
    };
    surfaces(&state.surface, &state.depth_surface, &frame.opaque);
    lines(&state.line, &state.depth_line, &data.opaque_lines);
    surfaces(
        &state.surface_blend,
        &state.depth_surface_blend,
        &frame.transparent,
    );
    lines(
        &state.line_blend,
        &state.depth_line_blend,
        &data.transparent_lines,
    );
    encoder.end_encoding();
}

#[cfg(test)]
mod tests;
