//! Reproducible CPU vs WGPU benchmark that writes a machine-readable JSON artifact.
//!
//! ```text
//! cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
//!     --resolutions 720p,1080p,4k --frames 30 --runs 3 --out gpu-bench.json
//! ```
//!
//! Options (all optional):
//!
//! * `--frames N`: frames per run (default 30).
//! * `--runs N`: warm paired runs per scene and resolution (default 3).
//! * `--resolutions LIST`: comma-separated `720p`, `1080p`, `4k`, `8k` or `WxH`
//!   (default 720p, 1080p and 4k; 8k is opt-in because its CPU reference is slow).
//! * `--scenes LIST`: comma-separated scene names (default all; see `SCENES`).
//! * `--out PATH`: write the JSON artifact to `PATH` instead of stdout.
//!
//! For each scene and resolution:
//!
//! 1. A cold run on a fresh `TinySkiaBackend` and a fresh `WgpuBackend`. The GPU
//!    run records device and pipeline creation (`init_ms`) apart from the frames.
//! 2. `--runs` warm runs on the same two backends, with the same inputs. Pairs
//!    alternate which backend goes first, so drift (thermal, caches) does not
//!    always favour one side.
//!
//! The GPU side goes through `render_stream`, the path the CLI takes for
//! `--backend gpu`. The CPU side renders frames in parallel on every core with
//! `TinySkiaBackend::render_frame`, like `--backend native`. Frame times are
//! per frame. FPS is frames over wall-clock time, so it includes parallelism on
//! both sides: the GPU path also renders CPU-fallback frames on worker threads.
//! Every frame is read back to host memory and dropped. Video encoding is not
//! measured. The summary only calls a backend faster when there are at least
//! three warm pairs and the warm FPS ranges are more than 5% apart. Numbers
//! depend on the machine and are not portable.

#[cfg(not(feature = "gpu"))]
fn main() {
    eprintln!("Rebuild with `--features gpu` to run this example.");
}

#[cfg(feature = "gpu")]
fn main() {
    if let Err(error) = bench::run() {
        eprintln!("gpu_profile: {error}");
        std::process::exit(2);
    }
}

#[cfg(feature = "gpu")]
mod bench {
    use rust_motion_rasterizer::{
        BlendMode, Color, FrameConfig, GpuAdapterInfo, GpuFallbackBreakdown, ImageFit, MaskMode,
        ProfilingSummary, RasterizerBackend, Scene, SceneFilter, SceneNode, TinySkiaBackend,
        WgpuBackend,
    };
    use serde::Serialize;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    const SCHEMA: &str = "rust-motion.gpu-bench/1";
    const FPS: f64 = 30.0;
    /// A verdict needs at least this many warm pairs...
    const MIN_PAIRS_FOR_VERDICT: usize = 3;
    /// ...and the slower side's best run must trail the faster side's worst by this much.
    const VERDICT_MARGIN: f64 = 0.05;

    type SceneFn = fn(&SceneInput) -> Scene;

    /// Everything a scene builder needs for one frame.
    struct SceneInput<'a> {
        frame: u32,
        width: f32,
        height: f32,
        image: &'a str,
    }

    impl SceneInput<'_> {
        /// Layout scale relative to 1080p.
        fn s(&self) -> f32 {
            self.height / 1080.0
        }
    }

    /// Benchmark corpus: name, what it exercises, builder.
    const SCENES: &[(&str, &str, SceneFn)] = &[
        ("vector_grid", "350 rounded, stroked rects", vector_grid),
        ("text_80", "80 text nodes through the glyph atlas", text_80),
        (
            "media_images",
            "12 scaled images from one PNG",
            media_images,
        ),
        (
            "vfx_blur_layer",
            "layer with a GPU compute blur",
            vfx_blur_layer,
        ),
        (
            "vfx_hue_rotate",
            "layer with a GPU color effect",
            vfx_hue_rotate,
        ),
        (
            "mixed_noise_island",
            "fractal noise as a bounded CPU island in a GPU frame",
            mixed_noise_island,
        ),
        (
            "mixed_unsharp",
            "unsharp-mask layer, a whole-frame CPU fallback",
            mixed_unsharp,
        ),
    ];

    fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color, s: f32) -> SceneNode {
        SceneNode::Rect {
            x,
            y,
            w,
            h,
            fill,
            stroke: Some(Color::rgba(255, 255, 255, 40)),
            stroke_width: s,
            corner_radius: 4.0 * s,
        }
    }

    fn vector_grid(input: &SceneInput) -> Scene {
        let (w, h, s) = (input.width, input.height, input.s());
        let mut nodes = vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
            fill: Color::rgb(8, 8, 18),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }];
        let (cols, rows) = (25u32, 14u32);
        let (cell_w, cell_h) = (w / cols as f32, h / rows as f32);
        for row in 0..rows {
            for col in 0..cols {
                let hue = (col * rows + row) as f32 / (cols * rows) as f32;
                nodes.push(rect(
                    col as f32 * cell_w + 2.0 * s + (input.frame % 8) as f32 * s,
                    row as f32 * cell_h + 2.0 * s,
                    cell_w - 4.0 * s,
                    cell_h - 4.0 * s,
                    Color::rgba((255.0 * (1.0 - hue)) as u8, (200.0 * hue) as u8, 180, 210),
                    s,
                ));
            }
        }
        Scene { nodes }
    }

    fn text_80(input: &SceneInput) -> Scene {
        let s = input.s();
        let nodes = (0..80u32)
            .map(|index| SceneNode::Text {
                x: (40.0 + (index % 8) as f32 * 230.0) * s,
                y: (70.0 + (index / 8) as f32 * 92.0) * s,
                content: format!("Atlas text {:02} frame {}", index, input.frame % 10),
                font_size: 28.0 * s,
                color: Color::rgba(230, 240, 255, 255),
                font_weight: 400,
                font_sources: Vec::new(),
            })
            .collect();
        Scene { nodes }
    }

    fn media_images(input: &SceneInput) -> Scene {
        let s = input.s();
        let mut scene = vector_grid(input);
        scene.nodes.truncate(1);
        for index in 0..12u32 {
            scene.nodes.push(SceneNode::Image {
                src: input.image.to_string(),
                x: (60.0 + (index % 4) as f32 * 460.0 + input.frame as f32) * s,
                y: (60.0 + (index / 4) as f32 * 330.0) * s,
                w: 400.0 * s,
                h: 300.0 * s,
                fit: ImageFit::Cover,
                opacity: 1.0,
            });
        }
        scene
    }

    fn layer_with(input: &SceneInput, filters: Vec<SceneFilter>) -> Scene {
        let s = input.s();
        let mut scene = vector_grid(input);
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
                (200.0 + input.frame as f32) * s,
                200.0 * s,
                900.0 * s,
                500.0 * s,
                Color::rgb(240, 160, 40),
                s,
            )],
        });
        scene
    }

    fn vfx_blur_layer(input: &SceneInput) -> Scene {
        layer_with(
            input,
            vec![SceneFilter::Blur {
                sigma: 6.0 * input.s(),
            }],
        )
    }

    fn vfx_hue_rotate(input: &SceneInput) -> Scene {
        layer_with(input, vec![SceneFilter::HueRotate { degrees: 40.0 }])
    }

    fn mixed_noise_island(input: &SceneInput) -> Scene {
        let s = input.s();
        let mut scene = vector_grid(input);
        scene.nodes.push(SceneNode::FractalNoise {
            x: 300.0 * s,
            y: 200.0 * s,
            w: 480.0 * s,
            h: 320.0 * s,
            noise_type: Default::default(),
            fractal_type: Default::default(),
            contrast: 1.0,
            brightness: 0.0,
            complexity: 3,
            scale_x: 48.0 * s,
            scale_y: 48.0 * s,
            evolution: input.frame as f32 * 0.05,
            seed: 9,
            opacity: 0.85,
        });
        scene
    }

    fn mixed_unsharp(input: &SceneInput) -> Scene {
        layer_with(
            input,
            vec![SceneFilter::UnsharpMask {
                amount: 1.0,
                radius: 2.0 * input.s(),
                threshold: 0.0,
            }],
        )
    }

    struct Options {
        frames: u32,
        runs: u32,
        resolutions: Vec<(String, u32, u32)>,
        scenes: Vec<&'static (&'static str, &'static str, SceneFn)>,
        out: Option<PathBuf>,
    }

    fn parse_resolution(value: &str) -> Result<(String, u32, u32), String> {
        let preset = match value.to_ascii_lowercase().as_str() {
            "720p" => Some((1280, 720)),
            "1080p" => Some((1920, 1080)),
            "4k" | "2160p" => Some((3840, 2160)),
            "8k" | "4320p" => Some((7680, 4320)),
            _ => None,
        };
        if let Some((w, h)) = preset {
            return Ok((value.to_ascii_lowercase(), w, h));
        }
        let (w, h) = value
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .filter(|&(w, h): &(u32, u32)| w > 0 && h > 0)
            .ok_or_else(|| {
                format!("invalid resolution '{value}' (use 720p, 1080p, 4k, 8k or WxH)")
            })?;
        Ok((format!("{w}x{h}"), w, h))
    }

    fn parse_options(args: &[String]) -> Result<Options, String> {
        let mut options = Options {
            frames: 30,
            runs: 3,
            resolutions: ["720p", "1080p", "4k"]
                .iter()
                .map(|r| parse_resolution(r))
                .collect::<Result<_, _>>()?,
            scenes: SCENES.iter().collect(),
            out: None,
        };
        let mut iter = args.iter();
        while let Some(flag) = iter.next() {
            let mut value = || {
                iter.next()
                    .ok_or_else(|| format!("{flag} needs a value"))
                    .cloned()
            };
            match flag.as_str() {
                "--frames" => {
                    options.frames = value()?
                        .parse()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or("--frames must be a positive integer")?;
                }
                "--runs" => {
                    options.runs = value()?
                        .parse()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or("--runs must be a positive integer")?;
                }
                "--resolutions" => {
                    options.resolutions = value()?
                        .split(',')
                        .map(|r| parse_resolution(r.trim()))
                        .collect::<Result<_, _>>()?;
                }
                "--scenes" => {
                    options.scenes = value()?
                        .split(',')
                        .map(|name| {
                            SCENES
                                .iter()
                                .find(|(n, _, _)| *n == name.trim())
                                .ok_or_else(|| format!("unknown scene '{name}'"))
                        })
                        .collect::<Result<_, _>>()?;
                }
                "--out" => options.out = Some(PathBuf::from(value()?)),
                other => return Err(format!("unknown option '{other}'")),
            }
        }
        Ok(options)
    }

    #[derive(Serialize)]
    struct Commit {
        sha: Option<String>,
        dirty: Option<bool>,
        source: &'static str,
    }

    fn git(args: &[&str]) -> Option<String> {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn commit() -> Commit {
        if let Ok(sha) = std::env::var("GITHUB_SHA") {
            return Commit {
                sha: Some(sha),
                dirty: None,
                source: "GITHUB_SHA",
            };
        }
        match git(&["rev-parse", "HEAD"]) {
            Some(sha) => Commit {
                sha: Some(sha),
                dirty: git(&["status", "--porcelain", "--untracked-files=no"])
                    .map(|status| !status.is_empty()),
                source: "git",
            },
            None => Commit {
                sha: None,
                dirty: None,
                source: "unknown",
            },
        }
    }

    #[derive(Serialize)]
    struct Metadata {
        schema: &'static str,
        created_unix: u64,
        command: String,
        commit: Commit,
        crate_version: &'static str,
        build_profile: &'static str,
        features: Vec<&'static str>,
        os: &'static str,
        arch: &'static str,
        cpu_threads: usize,
        adapter: GpuAdapterInfo,
        frames_per_run: u32,
        warm_runs: u32,
        fps: f64,
        gpu_path: &'static str,
        cpu_reference: &'static str,
        encode: &'static str,
        hardware_utilization: Option<f64>,
        hardware_utilization_note: &'static str,
    }

    #[derive(Serialize, Clone, Copy, Default)]
    struct FrameTimes {
        min_ms: f64,
        p50_ms: f64,
        p95_ms: f64,
        max_ms: f64,
        mean_ms: f64,
    }

    impl FrameTimes {
        fn from_ms(mut values: Vec<f64>) -> Self {
            if values.is_empty() {
                return Self::default();
            }
            values.sort_by(f64::total_cmp);
            let pick = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
            Self {
                min_ms: values[0],
                p50_ms: pick(0.50),
                p95_ms: pick(0.95),
                max_ms: values[values.len() - 1],
                mean_ms: values.iter().sum::<f64>() / values.len() as f64,
            }
        }
    }

    #[derive(Serialize)]
    struct GpuRunDetails {
        gpu_frames: u64,
        cpu_fallback_frames: u64,
        /// Share of frames that rendered on the GPU (bounded CPU islands included).
        gpu_frame_coverage: f64,
        fallback: GpuFallbackBreakdown,
        last_fallback_reason: Option<String>,
        cpu_island_frames: u64,
        cpu_island_pixels: u64,
        cpu_island_upload_bytes: u64,
        upload_bytes: u64,
        readback_bytes: u64,
        /// GPU execution time from timestamp queries, when the adapter supports them.
        gpu_exec_p50_ms: Option<f64>,
        /// Per-frame p50 of each host-side stage, to show where frame time goes.
        stages_p50_ms: StageP50s,
        profile: ProfilingSummary,
    }

    /// Per-frame p50 of the host-side stages of the GPU path, in milliseconds.
    /// Stages overlap across frames in flight, so they need not sum to the
    /// frame interval.
    #[derive(Serialize)]
    struct StageP50s {
        scene_eval: f64,
        scene_compile: f64,
        upload: f64,
        encode_submit: f64,
        cpu_render: f64,
        submission_wait: f64,
        readback: f64,
    }

    impl StageP50s {
        fn from_profile(profile: &ProfilingSummary) -> Self {
            Self {
                scene_eval: profile.scene_eval.p50_ms,
                scene_compile: profile.scene_compile.p50_ms,
                upload: profile.upload.p50_ms,
                encode_submit: profile.encode_submit.p50_ms,
                cpu_render: profile.cpu_render.p50_ms,
                submission_wait: profile.submission_wait.p50_ms,
                readback: profile.readback.p50_ms,
            }
        }
    }

    #[derive(Serialize)]
    struct Run {
        backend: &'static str,
        phase: &'static str,
        run: u32,
        /// 0 when this backend ran first in its pair, 1 when second.
        order_in_pair: u32,
        frames: u32,
        wall_ms: f64,
        fps: f64,
        frame_times: FrameTimes,
        #[serde(skip_serializing_if = "Option::is_none")]
        init_ms: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gpu: Option<GpuRunDetails>,
    }

    #[derive(Serialize)]
    struct Range {
        min: f64,
        median: f64,
        max: f64,
    }

    impl Range {
        fn of(mut values: Vec<f64>) -> Self {
            values.sort_by(f64::total_cmp);
            Self {
                min: values[0],
                median: values[values.len() / 2],
                max: values[values.len() - 1],
            }
        }
    }

    #[derive(Serialize)]
    struct Summary {
        cpu_warm_fps: Range,
        gpu_warm_fps: Range,
        /// Median GPU FPS over median CPU FPS.
        median_speedup: f64,
        gpu_frame_coverage: f64,
        /// `gpu_faster` or `cpu_faster` when there are at least 3 warm pairs and one
        /// side's slowest run beats the other's fastest by more than 5%; otherwise
        /// `inconclusive`.
        verdict: &'static str,
    }

    #[derive(Serialize)]
    struct Case {
        scene: &'static str,
        description: &'static str,
        resolution: String,
        width: u32,
        height: u32,
        runs: Vec<Run>,
        summary: Summary,
    }

    #[derive(Serialize)]
    struct Artifact {
        metadata: Metadata,
        cases: Vec<Case>,
    }

    struct Workload<'a> {
        build: SceneFn,
        width: u32,
        height: u32,
        frames: u32,
        image: &'a str,
    }

    impl Workload<'_> {
        fn scene(&self, frame: u32) -> Scene {
            (self.build)(&SceneInput {
                frame,
                width: self.width as f32,
                height: self.height as f32,
                image: self.image,
            })
        }

        fn config(&self, frame: u32) -> FrameConfig {
            FrameConfig::new(self.width, self.height, frame, FPS)
        }
    }

    /// Render frames in parallel on every core, as `--backend native` does.
    fn run_cpu(cpu: &TinySkiaBackend, work: &Workload) -> Result<Run, String> {
        use std::sync::atomic::{AtomicU32, Ordering};
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(work.frames as usize);
        let next = AtomicU32::new(0);
        let started = Instant::now();
        let per_thread: Vec<Result<Vec<f64>, String>> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let mut times = Vec::new();
                        loop {
                            let frame = next.fetch_add(1, Ordering::Relaxed);
                            if frame >= work.frames {
                                return Ok(times);
                            }
                            let frame_started = Instant::now();
                            cpu.render_frame(&work.scene(frame), &work.config(frame))
                                .map_err(|error| format!("CPU render failed: {error}"))?;
                            times.push(frame_started.elapsed().as_secs_f64() * 1000.0);
                        }
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| {
                    worker
                        .join()
                        .unwrap_or_else(|_| Err("CPU worker panicked".into()))
                })
                .collect()
        });
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut times = Vec::with_capacity(work.frames as usize);
        for result in per_thread {
            times.extend(result?);
        }
        Ok(Run {
            backend: "cpu",
            phase: "",
            run: 0,
            order_in_pair: 0,
            frames: work.frames,
            wall_ms,
            fps: f64::from(work.frames) * 1000.0 / wall_ms,
            frame_times: FrameTimes::from_ms(times),
            init_ms: None,
            gpu: None,
        })
    }

    fn run_gpu(gpu: &WgpuBackend, work: &Workload) -> Result<Run, String> {
        gpu.reset_profiling();
        let stats = gpu.render_stats();
        let fallback = gpu.fallback_breakdown();
        let islands = (
            gpu.cpu_island_frames(),
            gpu.cpu_island_pixels(),
            gpu.cpu_island_upload_bytes(),
        );
        let started = Instant::now();
        gpu.render_stream(
            work.frames,
            &|frame| Ok(work.scene(frame)),
            &|frame| work.config(frame),
            &mut |_frame, _rgba: &[u8]| Ok(()),
        )
        .map_err(|error| format!("GPU render failed: {error}"))?;
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;

        let after = gpu.render_stats();
        let gpu_frames = after.gpu_frames - stats.gpu_frames;
        let cpu_fallback_frames = after.cpu_fallback_frames - stats.cpu_fallback_frames;
        let profile = gpu.profile_summary();
        let total = profile.total_frame.clone();
        Ok(Run {
            backend: "wgpu",
            phase: "",
            run: 0,
            order_in_pair: 0,
            frames: work.frames,
            wall_ms,
            fps: f64::from(work.frames) * 1000.0 / wall_ms,
            frame_times: FrameTimes {
                min_ms: total.min_ms,
                p50_ms: total.p50_ms,
                p95_ms: total.p95_ms,
                max_ms: total.max_ms,
                mean_ms: total.mean_ms,
            },
            init_ms: None,
            gpu: Some(GpuRunDetails {
                gpu_frames,
                cpu_fallback_frames,
                gpu_frame_coverage: gpu_frames as f64
                    / (gpu_frames + cpu_fallback_frames).max(1) as f64,
                fallback: gpu.fallback_breakdown().since(&fallback),
                last_fallback_reason: gpu.last_cpu_fallback_reason(),
                cpu_island_frames: gpu.cpu_island_frames() - islands.0,
                cpu_island_pixels: gpu.cpu_island_pixels() - islands.1,
                cpu_island_upload_bytes: gpu.cpu_island_upload_bytes() - islands.2,
                upload_bytes: profile.upload.total_bytes,
                readback_bytes: profile.readback.total_bytes,
                gpu_exec_p50_ms: profile.gpu_exec.as_ref().map(|stage| stage.p50_ms),
                stages_p50_ms: StageP50s::from_profile(&profile),
                profile,
            }),
        })
    }

    fn write_test_image(dir: &Path) -> Result<String, String> {
        let path = dir.join("gpu_profile_media.png");
        let image = image::RgbaImage::from_fn(512, 512, |x, y| {
            let checker = ((x / 32) + (y / 32)) % 2 == 0;
            image::Rgba([
                (x / 2) as u8,
                (y / 2) as u8,
                if checker { 220 } else { 60 },
                255,
            ])
        });
        image
            .save(&path)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn summarize(runs: &[Run]) -> Summary {
        let warm = |backend: &str| -> Vec<f64> {
            runs.iter()
                .filter(|run| run.phase == "warm" && run.backend == backend)
                .map(|run| run.fps)
                .collect()
        };
        let cpu = Range::of(warm("cpu"));
        let gpu = Range::of(warm("wgpu"));
        let coverage = {
            let (gpu_frames, fallback) = runs
                .iter()
                .filter(|run| run.phase == "warm")
                .filter_map(|run| run.gpu.as_ref())
                .fold((0, 0), |(g, f), d| {
                    (g + d.gpu_frames, f + d.cpu_fallback_frames)
                });
            gpu_frames as f64 / (gpu_frames + fallback).max(1) as f64
        };
        let paired_runs = warm("cpu").len().min(warm("wgpu").len());
        let verdict = if paired_runs < MIN_PAIRS_FOR_VERDICT {
            "inconclusive"
        } else if gpu.min > cpu.max * (1.0 + VERDICT_MARGIN) {
            "gpu_faster"
        } else if cpu.min > gpu.max * (1.0 + VERDICT_MARGIN) {
            "cpu_faster"
        } else {
            "inconclusive"
        };
        Summary {
            median_speedup: gpu.median / cpu.median,
            cpu_warm_fps: cpu,
            gpu_warm_fps: gpu,
            gpu_frame_coverage: coverage,
            verdict,
        }
    }

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let options = parse_options(&args)?;

        let scratch =
            std::env::temp_dir().join(format!("rust-motion-gpu-bench-{}", std::process::id()));
        std::fs::create_dir_all(&scratch)
            .map_err(|error| format!("cannot create {}: {error}", scratch.display()))?;
        let image = write_test_image(&scratch)?;

        let probe =
            WgpuBackend::new().map_err(|error| format!("GPU backend unavailable: {error}"))?;
        let adapter = probe.adapter_info().clone();
        drop(probe);
        if adapter.is_software {
            eprintln!(
                "gpu_profile: adapter '{}' renders on the CPU; GPU numbers will not reflect hardware",
                adapter.name
            );
        }

        let mut features = vec!["gpu"];
        if cfg!(feature = "metal") {
            features.push("metal");
        }
        if cfg!(feature = "ffmpeg-cli") {
            features.push("ffmpeg-cli");
        }
        let metadata = Metadata {
            schema: SCHEMA,
            created_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            command: std::iter::once("gpu_profile".to_string())
                .chain(args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
            commit: commit(),
            crate_version: env!("CARGO_PKG_VERSION"),
            build_profile: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            features,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            cpu_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            adapter,
            frames_per_run: options.frames,
            warm_runs: options.runs,
            fps: FPS,
            gpu_path: "WgpuBackend::render_stream (the CLI --backend gpu path), RGBA readback",
            cpu_reference:
                "TinySkiaBackend::render_frame, frames in parallel on cpu_threads threads \
                            (like --backend native)",
            encode: "not measured: frames are read back and dropped",
            hardware_utilization: None,
            hardware_utilization_note:
                "not measured: needs vendor tooling; use gpu_frame_coverage \
                                        and gpu_exec_p50_ms instead",
        };
        if metadata.build_profile == "debug" {
            eprintln!("gpu_profile: debug build; pass --release for representative numbers");
        }

        let mut cases = Vec::new();
        for (resolution, width, height) in &options.resolutions {
            for &&(name, description, build) in &options.scenes {
                let work = Workload {
                    build,
                    width: *width,
                    height: *height,
                    frames: options.frames,
                    image: &image,
                };
                let mut runs = Vec::new();

                let cpu = TinySkiaBackend::headless();
                let mut cold = run_cpu(&cpu, &work)?;
                cold.phase = "cold";
                runs.push(cold);

                let init_started = Instant::now();
                let gpu = WgpuBackend::new()
                    .map_err(|error| format!("GPU backend unavailable: {error}"))?
                    .with_profiling(true);
                let init_ms = init_started.elapsed().as_secs_f64() * 1000.0;
                let mut cold = run_gpu(&gpu, &work)?;
                cold.phase = "cold";
                cold.init_ms = Some(init_ms);
                runs.push(cold);

                for run in 0..options.runs {
                    let gpu_first = run % 2 == 0;
                    for position in 0..2u32 {
                        let mut record = if (position == 0) == gpu_first {
                            run_gpu(&gpu, &work)?
                        } else {
                            run_cpu(&cpu, &work)?
                        };
                        record.phase = "warm";
                        record.run = run;
                        record.order_in_pair = position;
                        runs.push(record);
                    }
                }

                let summary = summarize(&runs);
                eprintln!(
                    "{resolution:>6} {name:<20} cpu {:>7.1} fps  gpu {:>7.1} fps  x{:<5.2} coverage {:>5.1}%  {}",
                    summary.cpu_warm_fps.median,
                    summary.gpu_warm_fps.median,
                    summary.median_speedup,
                    summary.gpu_frame_coverage * 100.0,
                    summary.verdict,
                );
                cases.push(Case {
                    scene: name,
                    description,
                    resolution: resolution.clone(),
                    width: *width,
                    height: *height,
                    runs,
                    summary,
                });
            }
        }
        let _ = std::fs::remove_dir_all(&scratch);

        let artifact = Artifact { metadata, cases };
        let json = serde_json::to_string_pretty(&artifact)
            .map_err(|error| format!("cannot serialize the artifact: {error}"))?;
        match &options.out {
            Some(path) => {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
                }
                std::fs::write(path, json + "\n")
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
                eprintln!("gpu_profile: wrote {}", path.display());
            }
            None => println!("{json}"),
        }
        Ok(())
    }
}
