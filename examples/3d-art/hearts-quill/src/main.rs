//! Renders one of two still artworks to a PNG file.
//!
//! `hearts-quill <hearts|quill> [--width N] [--height N] [--spp N] [--noise X] [--depth N]
//! [--seed N] [--exposure X] [--aperture X] [--out FILE]`
//!
//! Without `--out`, the image goes to `out/<scene>.png` in this project's directory.

mod bvh;
mod hearts;
mod inflate;
mod math;
mod post;
mod quill;
mod render;
mod rng;
mod scene;

use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let what = args.get(1).map(String::as_str).unwrap_or("hearts");
    let opt = |name: &str, default: &str| -> String {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(|| default.to_owned())
    };
    let set = render::Settings {
        width: opt("--width", "1080").parse()?,
        height: opt("--height", "1350").parse()?,
        spp: opt("--spp", "64").parse()?,
        noise: opt("--noise", "0.0").parse()?,
        depth: opt("--depth", "6").parse()?,
        seed: opt("--seed", "7").parse()?,
    };
    let out = match opt("--out", "") {
        path if path.is_empty() => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out")
            .join(format!("{what}.png")),
        path => PathBuf::from(path),
    };

    let t0 = Instant::now();
    let (scene, mut cam, mut grade) = match what {
        "hearts" => hearts::build(),
        "quill" => quill::build(),
        other => return Err(format!("unknown scene {other}").into()),
    };
    // Art-direction overrides, so a look can be tried without rebuilding.
    grade.exposure *= opt("--exposure", "1").parse::<f32>()?;
    cam.aperture *= opt("--aperture", "1").parse::<f32>()?;
    // Create the directory now, so a bad path fails before the long render.
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let t1 = Instant::now();
    let (img, mean_spp) = render::render(&scene, &cam, &set);
    let t2 = Instant::now();
    let rgb = post::develop(&img, set.width, set.height, &grade);
    post::write_png(&out, &rgb, set.width, set.height)?;
    let t3 = Instant::now();
    println!(
        "{what} {}x{} max_spp={} mean_spp={mean_spp:.1} depth={} threads={} instances={} unique_tris={} \
         build={:.2}s trace={:.2}s post={:.2}s total={:.2}s -> {}",
        set.width,
        set.height,
        set.spp,
        set.depth,
        rayon::current_num_threads(),
        scene.instance_count(),
        scene.unique_triangles(),
        (t1 - t0).as_secs_f64(),
        (t2 - t1).as_secs_f64(),
        (t3 - t2).as_secs_f64(),
        (t3 - t0).as_secs_f64(),
        out.display(),
    );
    Ok(())
}
