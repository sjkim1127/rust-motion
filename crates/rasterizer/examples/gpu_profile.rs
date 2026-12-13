//! Measure where GPU frame time goes and compare it with the CPU reference.
//!
//! ```text
//! cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- [frames]
//! ```
//!
//! Every scene is rendered through `render_stream` (the path the CLI uses for
//! `--backend gpu`) with stage profiling enabled, then the same frames are
//! rendered once through `TinySkiaBackend`. Numbers are wall-clock on the
//! machine that runs the example; they are not portable across hardware.

#[cfg(not(feature = "gpu"))]
fn main() {
    eprintln!("Rebuild with `--features gpu` to run this example.");
}

#[cfg(feature = "gpu")]
fn main() {
    use rust_motion_rasterizer::{
        BlendMode, Color, FrameConfig, MaskMode, RasterizerBackend, Scene, SceneFilter, SceneNode,
        TinySkiaBackend, WgpuBackend,
    };
    use std::time::Instant;

    const W: u32 = 1920;
    const H: u32 = 1080;
    const FPS: f64 = 30.0;

    fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> SceneNode {
        SceneNode::Rect {
            x,
            y,
            w,
            h,
            fill,
            stroke: Some(Color::rgba(255, 255, 255, 40)),
            stroke_width: 1.0,
            corner_radius: 4.0,
        }
    }

    fn grid(frame: u32) -> Scene {
        let mut nodes = vec![rect(0.0, 0.0, W as f32, H as f32, Color::rgb(8, 8, 18))];
        let (cols, rows) = (25u32, 14u32);
        for row in 0..rows {
            for col in 0..cols {
                let hue = (col * rows + row) as f32 / (cols * rows) as f32;
                nodes.push(rect(
                    col as f32 * (W as f32 / cols as f32) + 2.0 + (frame % 8) as f32,
                    row as f32 * (H as f32 / rows as f32) + 2.0,
                    W as f32 / cols as f32 - 4.0,
                    H as f32 / rows as f32 - 4.0,
                    Color::rgba((255.0 * (1.0 - hue)) as u8, (200.0 * hue) as u8, 180, 210),
                ));
            }
        }
        Scene { nodes }
    }

    fn text(frame: u32) -> Scene {
        let nodes = (0..80u32)
            .map(|index| SceneNode::Text {
                x: 40.0 + (index % 8) as f32 * 230.0,
                y: 70.0 + (index / 8) as f32 * 92.0,
                content: format!("Atlas text {:02} frame {}", index, frame % 10),
                font_size: 28.0,
                color: Color::rgba(230, 240, 255, 255),
                font_weight: 400,
                font_sources: Vec::new(),
            })
            .collect();
        Scene { nodes }
    }

    fn layer_with(frame: u32, filters: Vec<SceneFilter>) -> Scene {
        let mut scene = grid(frame);
        scene.nodes.truncate(40);
        scene.nodes.push(SceneNode::Layer {
            opacity: 0.9,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters,
            shadow: None,
            children: vec![rect(
                200.0 + frame as f32,
                200.0,
                900.0,
                500.0,
                Color::rgb(240, 160, 40),
            )],
        });
        scene
    }

    let frames: u32 = std::env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);

    let scenes: Vec<(&str, Box<dyn Fn(u32) -> Scene + Sync>)> = vec![
        ("grid_25x14", Box::new(grid)),
        ("text_80_nodes", Box::new(text)),
        (
            "layer_blur (GPU compute)",
            Box::new(|f| layer_with(f, vec![SceneFilter::Blur { sigma: 6.0 }])),
        ),
        (
            "layer_hue_rotate (GPU effect)",
            Box::new(|f| layer_with(f, vec![SceneFilter::HueRotate { degrees: 40.0 }])),
        ),
        (
            "layer_unsharp (CPU filter)",
            Box::new(|f| {
                layer_with(
                    f,
                    vec![SceneFilter::UnsharpMask {
                        amount: 1.0,
                        radius: 2.0,
                        threshold: 0.0,
                    }],
                )
            }),
        ),
    ];

    let gpu = match WgpuBackend::new() {
        Ok(gpu) => gpu.with_profiling(true),
        Err(error) => {
            eprintln!("GPU backend unavailable: {error}");
            std::process::exit(2);
        }
    };
    let cpu = TinySkiaBackend::headless();

    println!("frames per scene: {frames}, resolution {W}x{H}\n");
    for (name, make) in &scenes {
        gpu.reset_profiling();
        let before = gpu.render_stats();
        let started = Instant::now();
        let result = gpu.render_stream(
            frames,
            &|f| Ok(make(f)),
            &|f| FrameConfig::new(W, H, f, FPS),
            &mut |_f, _rgba: &[u8]| Ok(()),
        );
        let gpu_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Err(error) = result {
            println!("== {name}: GPU stream failed: {error}\n");
            continue;
        }
        let after = gpu.render_stats();

        let started = Instant::now();
        for f in 0..frames {
            let _ = cpu
                .render_frame(&make(f), &FrameConfig::new(W, H, f, FPS))
                .expect("cpu render");
        }
        let cpu_ms = started.elapsed().as_secs_f64() * 1000.0;

        println!("== {name}");
        println!(
            "   GPU render_stream: {:.2} ms/frame | CPU render_frame (1 thread): {:.2} ms/frame",
            gpu_ms / f64::from(frames),
            cpu_ms / f64::from(frames)
        );
        println!(
            "   gpu_frames={} cpu_fallback_frames={} last_fallback={:?}",
            after.gpu_frames - before.gpu_frames,
            after.cpu_fallback_frames - before.cpu_fallback_frames,
            gpu.last_cpu_fallback_reason()
        );
        println!("{}\n", gpu.profile_summary().render_table());
    }
}
