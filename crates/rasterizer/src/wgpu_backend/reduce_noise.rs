//! The passes of Reduce Noise (`reduce_noise.wgsl`).

use super::color::{bind_group_for, ColorPipelines};
use super::types::bytemuck_cast;
use crate::render_ir::photo_ops::REDUCE_NOISE_REACH;
use rust_motion_algo::gauss_box_weights;
use wgpu::util::DeviceExt;

const ENTRIES: [&str; 11] = [
    "cs_planes",
    "cs_blur_rows",
    "cs_blur_columns",
    "cs_light_moments",
    "cs_light_model",
    "cs_light_apply",
    "cs_colour_moments",
    "cs_colour_products",
    "cs_colour_model",
    "cs_colour_apply",
    "cs_finish",
];

pub(crate) struct ReduceNoisePipelines {
    pipelines: Vec<(&'static str, wgpu::ComputePipeline)>,
}

impl ReduceNoisePipelines {
    /// `layout` reads two textures and writes a float one; `finish` writes the layer.
    pub(crate) fn new(
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        layout: &wgpu::PipelineLayout,
        finish: &wgpu::PipelineLayout,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_reduce_noise_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("reduce_noise.wgsl").into()),
        });
        let pipelines = ENTRIES
            .into_iter()
            .map(|entry_point| {
                let layout = if entry_point == "cs_finish" {
                    finish
                } else {
                    layout
                };
                let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry_point),
                    layout: Some(layout),
                    module: &module,
                    entry_point,
                    compilation_options: Default::default(),
                    cache,
                });
                (entry_point, pipeline)
            })
            .collect();
        Self { pipelines }
    }

    fn get(&self, entry: &str) -> Option<&wgpu::ComputePipeline> {
        self.pipelines
            .iter()
            .find(|(name, _)| *name == entry)
            .map(|(_, pipeline)| pipeline)
    }
}

/// A float texture over the padded domain.
struct Plane {
    view: wgpu::TextureView,
}

struct Passes<'a> {
    device: &'a wgpu::Device,
    encoder: &'a mut wgpu::CommandEncoder,
    pipelines: &'a ColorPipelines,
    reduce: &'a ReduceNoisePipelines,
    uniforms: wgpu::Buffer,
    domain: [u32; 2],
}

impl Passes<'_> {
    fn plane(&self) -> Plane {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compute_reduce_noise_plane"),
            size: wgpu::Extent3d {
                width: self.domain[0],
                height: self.domain[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Plane {
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
        }
    }

    fn buffer(&self, values: &[f32]) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_reduce_noise_values"),
                contents: bytemuck_cast(values),
                usage: wgpu::BufferUsages::STORAGE,
            })
    }

    fn run(
        &mut self,
        entry: &str,
        layout: &wgpu::BindGroupLayout,
        values: &wgpu::Buffer,
        source: &wgpu::TextureView,
        other: &wgpu::TextureView,
        target: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        let Some(pipeline) = self.reduce.get(entry) else {
            return;
        };
        let bind_group = bind_group_for(
            self.device,
            layout,
            source,
            target,
            &self.uniforms,
            values,
            Some(other),
        );
        let mut pass = self
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(entry),
                timestamp_writes: None,
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
    }

    /// A pass over the whole domain.
    fn step(
        &mut self,
        entry: &str,
        values: &wgpu::Buffer,
        source: &Plane,
        other: &Plane,
        target: &Plane,
    ) {
        let layout = &self.pipelines.level_bind_group_layout;
        self.run(
            entry,
            layout,
            values,
            &source.view,
            &other.view,
            &target.view,
            self.domain,
        );
    }

    /// Blurs `plane` with `weights` in place, through `scratch`.
    fn blur(&mut self, weights: &[f32], plane: &Plane, scratch: &Plane, unused: &Plane) {
        let mut values = vec![(weights.len() / 2) as f32];
        values.extend_from_slice(weights);
        let values = self.buffer(&values);
        self.step("cs_blur_rows", &values, plane, unused, scratch);
        self.step("cs_blur_columns", &values, scratch, unused, plane);
    }
}

/// The weights of a box blur of `radius`.
fn box_weights(radius: f32) -> Vec<f32> {
    let width = 2 * radius.max(0.0) as usize + 1;
    vec![1.0 / width as f32; width]
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipelines: &ColorPipelines,
    reduce: &ReduceNoisePipelines,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    [width, height]: [u32; 2],
    settings: &[f32],
) {
    let [_, blend, _, radius, colour, _, colour_radius, sharpen, _] = *settings else {
        return;
    };
    // A canvas at the limit of texture sizes gets a narrower margin.
    let limit = device.limits().max_texture_dimension_2d;
    let margin = REDUCE_NOISE_REACH.min(limit.saturating_sub(width.max(height)) / 2);
    let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("compute_reduce_noise_size"),
        contents: bytemuck_cast(&[[width, height, 0, 0]]),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let mut passes = Passes {
        device,
        encoder,
        pipelines,
        reduce,
        uniforms,
        domain: [width + 2 * margin, height + 2 * margin],
    };
    let settings = passes.buffer(settings);
    let [mut planes, mut next, a, b, scratch, spare] = std::array::from_fn(|_| passes.plane());
    let domain = passes.domain;
    let rows_layout = &pipelines.level_bind_group_layout;
    passes.run(
        "cs_planes",
        rows_layout,
        &settings,
        src_view,
        &spare.view,
        &planes.view,
        domain,
    );
    if blend > 0.0 {
        let weights = box_weights(radius);
        passes.step("cs_light_moments", &settings, &planes, &spare, &a);
        passes.blur(&weights, &a, &scratch, &spare);
        passes.step("cs_light_model", &settings, &a, &spare, &b);
        passes.blur(&weights, &b, &scratch, &spare);
        passes.step("cs_light_apply", &settings, &planes, &b, &next);
        std::mem::swap(&mut planes, &mut next);
    }
    if colour > 0.0 {
        let weights = box_weights(colour_radius);
        passes.step("cs_colour_moments", &settings, &planes, &spare, &a);
        passes.blur(&weights, &a, &scratch, &spare);
        passes.step("cs_colour_products", &settings, &planes, &spare, &b);
        passes.blur(&weights, &b, &scratch, &spare);
        passes.step("cs_colour_model", &settings, &a, &b, &next);
        passes.blur(&weights, &next, &scratch, &spare);
        passes.step("cs_colour_apply", &settings, &planes, &next, &a);
        planes = a;
    }
    if sharpen > 0.0 {
        passes.step("cs_light_moments", &settings, &planes, &spare, &next);
        passes.blur(&gauss_box_weights(1.0), &next, &scratch, &spare);
    }
    passes.run(
        "cs_finish",
        &pipelines.sharpen_bind_group_layout,
        &settings,
        &planes.view,
        &next.view,
        dst_view,
        [width, height],
    );
}
