//! Experimental prototype: a procedural SDF path tracer on a wgpu compute shader.

mod post;
mod scene;

use std::path::{Path, PathBuf};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    size: [u32; 4],
    tile: [u32; 4],
    cam_pos: [f32; 4],
    cam_target: [f32; 4],
    cam_lens: [f32; 4],
    spec_norm: [f32; 4],
}

struct Args {
    scene: String,
    width: u32,
    height: u32,
    spp: u32,
    batch: u32,
    band: u32,
    seed: u32,
    out: PathBuf,
}

fn parse_args() -> Args {
    let mut args = Args {
        scene: "jelly".into(),
        width: 1080,
        height: 1350,
        spp: 64,
        batch: 4,
        band: 135,
        seed: 7,
        out: PathBuf::new(),
    };
    let mut out = None;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .unwrap_or_else(|| panic!("missing value for {flag}"));
        match flag.as_str() {
            "--scene" => args.scene = value,
            "--width" => args.width = value.parse().expect("width"),
            "--height" => args.height = value.parse().expect("height"),
            "--spp" => args.spp = value.parse().expect("spp"),
            "--batch" => args.batch = value.parse().expect("batch"),
            "--band" => args.band = value.parse().expect("band"),
            "--seed" => args.seed = value.parse().expect("seed"),
            "--out" => out = Some(PathBuf::from(value)),
            _ => panic!("unknown flag {flag}"),
        }
    }
    // Without --out the image goes to out/<scene>.png inside this project.
    args.out = out.unwrap_or_else(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("out");
        dir.join(format!("{}.png", args.scene))
    });
    args
}

fn main() {
    let start = Instant::now();
    let args = parse_args();
    let scene = scene::build(&args.scene, args.width, args.height);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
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

    let source = format!("{}\n{}", include_str!("common.wgsl"), scene.shader);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("tracer"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("tracer"),
        layout: None,
        module: &module,
        entry_point: "main",
        compilation_options: Default::default(),
        cache: None,
    });

    let pixels = (args.width * args.height) as u64;
    let accum_size = pixels * 16;
    let accum = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("accum"),
        size: accum_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("staging"),
        size: accum_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("params"),
        size: std::mem::size_of::<Params>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let shapes = (!scene.shapes.is_empty()).then(|| {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shapes"),
            size: std::mem::size_of_val(scene.shapes.as_slice()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&scene.shapes));
        buffer
    });

    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: accum.as_entire_binding(),
        },
    ];
    if let Some(buffer) = &shapes {
        entries.push(wgpu::BindGroupEntry {
            binding: 2,
            resource: buffer.as_entire_binding(),
        });
    }
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let init_seconds = start.elapsed().as_secs_f64();

    let spec_norm = post::spectral_normalization();
    let render_start = Instant::now();
    let mut done = 0;
    let mut longest_pass = 0.0_f64;
    while done < args.spp {
        let count = args.batch.min(args.spp - done);
        let mut y = 0;
        while y < args.height {
            let y1 = (y + args.band).min(args.height);
            let params = Params {
                size: [args.width, args.height, done, count],
                tile: [y, y1, args.seed, scene.shapes.len() as u32],
                cam_pos: scene.cam_pos,
                cam_target: scene.cam_target,
                cam_lens: [scene.tan_half_fov, 0.0, 0.0, 0.0],
                spec_norm,
            };
            queue.write_buffer(&uniform, 0, bytemuck::bytes_of(&params));
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind, &[]);
                pass.dispatch_workgroups(args.width.div_ceil(8), (y1 - y).div_ceil(8), 1);
            }
            let pass_start = Instant::now();
            queue.submit(Some(encoder.finish()));
            device.poll(wgpu::Maintain::Wait);
            longest_pass = longest_pass.max(pass_start.elapsed().as_secs_f64());
            y = y1;
        }
        done += count;
    }

    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(&accum, 0, &staging, 0, accum_size);
    queue.submit(Some(encoder.finish()));
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map failed"));
    device.poll(wgpu::Maintain::Wait);
    let data: Vec<[f32; 4]> = bytemuck::cast_slice(&slice.get_mapped_range()).to_vec();
    let render_seconds = render_start.elapsed().as_secs_f64();

    let post_start = Instant::now();
    let rgb = post::finish(&data, args.width, args.height, args.spp, &scene.look);
    post::write_png(&args.out, args.width, args.height, &rgb);
    let post_seconds = post_start.elapsed().as_secs_f64();

    println!(
        "scene={} size={}x{} spp={} device=\"{}\" backend={:?} type={:?}",
        args.scene, args.width, args.height, args.spp, info.name, info.backend, info.device_type
    );
    println!(
        "init={init_seconds:.3}s render={render_seconds:.3}s post+png={post_seconds:.3}s \
         total={:.3}s longest_pass={longest_pass:.3}s",
        start.elapsed().as_secs_f64()
    );
}
