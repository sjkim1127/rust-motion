//! Experimental GPU path tracer for two toy compositions. Writes one PNG per run.

mod cluster;
mod creature;
mod gpu;
mod math;
mod post;
mod props;
mod scene;

use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: toys <cluster|creature> [out.png] [--spp N] [--size WxH] [--seed S] [--denoise]");
        std::process::exit(2);
    }
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let spp: u32 = value("--spp").map_or(64, |v| v.parse().expect("--spp"));
    let seed: u32 = value("--seed").map_or(1, |v| v.parse().expect("--seed"));
    let (width, height) = value("--size").map_or((1080, 1350), |v| {
        let (w, h) = v.split_once('x').expect("--size WxH");
        (w.parse().expect("width"), h.parse().expect("height"))
    });
    // Without an explicit path the image goes to `out/` inside this project.
    let out = match args.get(1) {
        Some(path) if !path.starts_with("--") => PathBuf::from(path),
        _ => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out")
            .join(format!("{}.png", args[0])),
    };

    let total = Instant::now();
    let scene = match args[0].as_str() {
        "cluster" => cluster::scene(),
        "creature" => creature::scene(),
        other => panic!("unknown scene {other}"),
    };
    let packed = scene.pack(width, height, seed);
    let build = total.elapsed().as_secs_f64();

    let start = Instant::now();
    let gpu = gpu::Gpu::new();
    let mut timing = gpu::Timing {
        init: start.elapsed().as_secs_f64(),
        trace: 0.0,
        readback: 0.0,
    };
    let mut accum = gpu.render(&packed, spp, &mut timing);

    let start = Instant::now();
    if args.iter().any(|a| a == "--denoise") {
        post::denoise(&mut accum, width as usize, height as usize);
    }
    let denoise_s = start.elapsed().as_secs_f64();

    let start = Instant::now();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).expect("create output directory");
    }
    post::write_png(&out, &accum, width, height, scene.exposure, scene.bloom).expect("write png");
    let post_s = start.elapsed().as_secs_f64();

    println!("wrote {}", out.display());
    println!("device: {}", gpu.adapter);
    println!(
        "objects {} primitives {} lights {}",
        packed.objs.len(),
        packed.prims.len(),
        packed.lights.len()
    );
    println!(
        "{width}x{height} spp {spp}: build {build:.3}s gpu-init {:.3}s trace {:.2}s readback {:.3}s denoise {denoise_s:.3}s post+png {post_s:.3}s total {:.2}s",
        timing.init,
        timing.trace,
        timing.readback,
        total.elapsed().as_secs_f64()
    );
}
