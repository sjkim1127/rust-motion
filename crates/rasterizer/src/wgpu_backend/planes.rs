//! Compute passes over float textures that extend past the canvas, which the
//! filters that read beyond its edges over several steps share.

use super::color::{bind_group_for, ColorPipelines};
use super::types::bytemuck_cast;
use wgpu::util::DeviceExt;

/// The entry points of one shader, by name. `cs_finish` writes the layer; the
/// others read two textures and write a float one.
pub(crate) struct PlanePipelines {
    pipelines: Vec<(&'static str, wgpu::ComputePipeline)>,
}

impl PlanePipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        layout: &wgpu::PipelineLayout,
        finish: &wgpu::PipelineLayout,
        source: &str,
        entries: &[&'static str],
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_plane_shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipelines = entries
            .iter()
            .map(|&entry_point| {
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
pub(super) struct Plane {
    pub(super) view: wgpu::TextureView,
}

pub(super) struct Passes<'a> {
    device: &'a wgpu::Device,
    encoder: &'a mut wgpu::CommandEncoder,
    pipelines: &'a ColorPipelines,
    kernels: &'a PlanePipelines,
    uniforms: wgpu::Buffer,
    pub(super) domain: [u32; 2],
}

impl<'a> Passes<'a> {
    /// Passes over a `domain` that extends past a `canvas`.
    pub(super) fn new(
        device: &'a wgpu::Device,
        encoder: &'a mut wgpu::CommandEncoder,
        pipelines: &'a ColorPipelines,
        kernels: &'a PlanePipelines,
        [width, height]: [u32; 2],
        domain: [u32; 2],
    ) -> Self {
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("compute_plane_size"),
            contents: bytemuck_cast(&[[width, height, 0, 0]]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        Self {
            device,
            encoder,
            pipelines,
            kernels,
            uniforms,
            domain,
        }
    }

    pub(super) fn plane(&self) -> Plane {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compute_plane"),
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

    pub(super) fn buffer(&self, values: &[f32]) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_plane_values"),
                contents: bytemuck_cast(values),
                usage: wgpu::BufferUsages::STORAGE,
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        &mut self,
        entry: &str,
        layout: &wgpu::BindGroupLayout,
        values: &wgpu::Buffer,
        source: &wgpu::TextureView,
        other: &wgpu::TextureView,
        target: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        let Some(pipeline) = self.kernels.get(entry) else {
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
    pub(super) fn step(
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
    pub(super) fn blur(&mut self, weights: &[f32], plane: &Plane, scratch: &Plane, unused: &Plane) {
        let mut values = vec![(weights.len() / 2) as f32];
        values.extend_from_slice(weights);
        let values = self.buffer(&values);
        self.step("cs_blur_rows", &values, plane, unused, scratch);
        self.step("cs_blur_columns", &values, scratch, unused, plane);
    }
}
