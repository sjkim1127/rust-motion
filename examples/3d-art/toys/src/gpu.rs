//! Headless wgpu driver: uploads the scene and accumulates samples strip by strip.

use crate::scene::Packed;
use std::time::Instant;
use wgpu::util::{BufferInitDescriptor, DeviceExt};

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    pub adapter: String,
}

pub struct Timing {
    pub init: f64,
    pub trace: f64,
    pub readback: f64,
}

impl Gpu {
    pub fn new() -> Gpu {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("no GPU adapter");
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: None,
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("no device");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("toys"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("trace"),
            layout: None,
            module: &module,
            entry_point: "main",
            compilation_options: Default::default(),
            cache: None,
        });
        Gpu {
            device,
            queue,
            pipeline,
            adapter: format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type),
        }
    }

    /// Returns three vec4 per pixel: radiance sum, albedo/depth sum, normal sum.
    pub fn render(&self, scene: &Packed, spp: u32, timing: &mut Timing) -> Vec<[f32; 4]> {
        let start = Instant::now();
        let mut globals = scene.globals;
        let [width, height, _, _] = globals.res;
        let storage = |data: &[u8]| {
            self.device.create_buffer_init(&BufferInitDescriptor {
                label: None,
                contents: data,
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let uniform = self.device.create_buffer_init(&BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&globals),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let prims = storage(bytemuck::cast_slice(&scene.prims));
        let objs = storage(bytemuck::cast_slice(&scene.objs));
        let mats = storage(bytemuck::cast_slice(&scene.mats));
        let decals = storage(bytemuck::cast_slice(&scene.decals));
        let lights = storage(bytemuck::cast_slice(&scene.lights));
        let size = u64::from(width) * u64::from(height) * 48;
        let accum = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let buffers = [&uniform, &prims, &objs, &mats, &decals, &lights, &accum];
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });

        let strip = 225u32;
        let mut in_flight = 0;
        for sample in 0..spp {
            let mut y0 = 0;
            while y0 < height {
                let y1 = (y0 + strip).min(height);
                globals.res = [width, height, y0, y1];
                globals.counts[2] = sample;
                self.queue
                    .write_buffer(&uniform, 0, bytemuck::bytes_of(&globals));
                let mut enc = self.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &bind, &[]);
                    pass.dispatch_workgroups(width.div_ceil(8), (y1 - y0).div_ceil(8), 1);
                }
                self.queue.submit([enc.finish()]);
                in_flight += 1;
                if in_flight == 4 {
                    self.device.poll(wgpu::Maintain::Wait);
                    in_flight = 0;
                }
                y0 = y1;
            }
        }
        self.device.poll(wgpu::Maintain::Wait);
        timing.trace = start.elapsed().as_secs_f64();

        let start = Instant::now();
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&accum, 0, &staging, 0, size);
        self.queue.submit([enc.finish()]);
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("readback failed"));
        self.device.poll(wgpu::Maintain::Wait);
        let data = bytemuck::cast_slice(&slice.get_mapped_range()).to_vec();
        timing.readback = start.elapsed().as_secs_f64();
        data
    }
}

#[cfg(test)]
mod tests;
