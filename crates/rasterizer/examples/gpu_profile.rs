//! Reproducible CPU vs WGPU benchmark that writes a machine-readable JSON artifact.
//!
//! ```text
//! cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
//!     --resolutions 720p,1080p,4k --frames 30 --runs 5 --out gpu-bench.json
//! ```
//!
//! Options (all optional):
//!
//! * `--frames N`: frames per run (default 30).
//! * `--runs N`: warm paired runs per scene and resolution (default 5).
//! * `--resolutions LIST`: comma-separated `720p`, `1080p`, `4k` or `WxH` (default all three presets).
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
//! 3. Correctness and coverage gates: sampled frames are compared with the CPU
//!    reference, every run must match its scene's expected GPU/fallback path,
//!    and strict GPU mode must accept or refuse the scene as expected. A failed
//!    gate exits non-zero after writing the artifact.
//!
//! The GPU side goes through `render_stream`, the path the CLI takes for
//! `--backend gpu`. The CPU side renders frames in parallel on every core with
//! `TinySkiaBackend::render_frame`, like `--backend native`. Frame times are
//! per frame. FPS is frames over wall-clock time, so it includes parallelism on
//! both sides: the GPU path also renders CPU-fallback frames on worker threads.
//! Every frame is read back to host memory and dropped. Video encoding is not
//! measured. A performance verdict needs at least five warm pairs and a 95%
//! confidence interval on the paired log speedup that excludes 1.05 (for
//! `gpu_faster`) or 1/1.05 (for `cpu_faster`); otherwise it is `inconclusive`.
//! Numbers depend on the machine and are not portable. The full design is in
//! `benchmarks/GPU_BENCHMARK_DESIGN.md`.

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
        BlendMode, Color, FrameConfig, GpuAdapterInfo, GpuFallbackBreakdown, GpuFallbackCategory,
        GradientStop, ImageFit, MaskMode, ProfilingSummary, RasterizerBackend, Scene, SceneFilter,
        SceneNode, TinySkiaBackend, WgpuBackend,
    };
    use serde::Serialize;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    const SCHEMA: &str = "rust-motion.gpu-bench/2";
    const FPS: f64 = 30.0;
    /// A verdict needs at least this many warm pairs...
    const MIN_PAIRS_FOR_VERDICT: usize = 5;
    /// ...and the 95% speedup interval must clear this margin on the faster side.
    const VERDICT_MARGIN: f64 = 0.05;
    type SceneFn = fn(&SceneInput) -> Scene;

    /// Conformance-style parity tolerance: mean difference plus outlier share.
    #[derive(Clone, Copy)]
    struct ParityTolerance {
        mean: f64,
        outlier_above: u8,
        outlier_fraction: f64,
        rationale: &'static str,
    }

    /// Integer-aligned output or a whole-frame CPU fallback: only 8-bit rounding.
    const PARITY_EXACT: ParityTolerance = ParityTolerance {
        mean: 0.5,
        outlier_above: 2,
        outlier_fraction: 0.0,
        rationale: "whole-frame CPU fallback or aligned fills differ only by rounding",
    };
    /// Curves, strokes, paths and text edges.
    const PARITY_EDGES: ParityTolerance = ParityTolerance {
        mean: 1.0,
        outlier_above: 32,
        outlier_fraction: 0.02,
        rationale: "rasterizers anti-alias curved and slanted edges differently",
    };
    /// Per-pixel color math and gradients.
    const PARITY_COLOR: ParityTolerance = ParityTolerance {
        mean: 1.5,
        outlier_above: 8,
        outlier_fraction: 0.03,
        rationale: "per-pixel color math is evaluated in float on the GPU and in 8-bit on the CPU",
    };
    /// Image sampling and blur kernels.
    const PARITY_SAMPLING: ParityTolerance = ParityTolerance {
        mean: 2.0,
        outlier_above: 32,
        outlier_fraction: 0.03,
        rationale: "texture filtering and blur taps differ at sample boundaries",
    };
    /// Hundreds of anti-aliased primitives: edge errors cover a larger share of the frame.
    const PARITY_COMPLEX_EDGES: ParityTolerance = ParityTolerance {
        mean: 4.0,
        outlier_above: 32,
        outlier_fraction: 0.07,
        rationale: "350 translucent stroked rects spread antialiasing differences across the frame",
    };
    /// Large overlapping blend layers: color math differs over a larger area.
    const PARITY_COMPLEX_COLOR: ParityTolerance = ParityTolerance {
        mean: 3.0,
        outlier_above: 32,
        outlier_fraction: 0.10,
        rationale: "large translucent blends accumulate float-vs-integer color rounding",
    };
    /// Dense image sampling and GPU frames composited around a bounded CPU island.
    const PARITY_COMPLEX_SAMPLING: ParityTolerance = ParityTolerance {
        mean: 4.0,
        outlier_above: 32,
        outlier_fraction: 0.09,
        rationale:
            "dense scaled textures, CPU-island readback and composites differ at sample boundaries",
    };
    /// Dense text at subpixel-scaled sizes and positions.
    const PARITY_COMPLEX_TEXT: ParityTolerance = ParityTolerance {
        mean: 8.0,
        outlier_above: 32,
        outlier_fraction: 0.08,
        rationale: "80 subpixel-scaled text nodes accumulate CPU-path versus glyph-atlas rasterization differences",
    };

    #[derive(Clone, Copy, Debug)]
    enum ExpectedPath {
        /// All frames render on the GPU with no bounded CPU island.
        GpuOnly,
        /// All frames render on the GPU with a bounded CPU island.
        GpuWithIsland,
        /// Every frame uses the whole-frame CPU fallback for this category.
        CpuFallback(GpuFallbackCategory),
    }

    impl ExpectedPath {
        fn label(self) -> &'static str {
            match self {
                Self::GpuOnly => "gpu_only",
                Self::GpuWithIsland => "gpu_with_island",
                Self::CpuFallback(GpuFallbackCategory::TextureLimit) => {
                    "cpu_fallback_texture_limit"
                }
                Self::CpuFallback(GpuFallbackCategory::OffscreenComposite) => {
                    "cpu_fallback_offscreen_composite"
                }
                Self::CpuFallback(GpuFallbackCategory::UnsupportedContent) => {
                    "cpu_fallback_unsupported_content"
                }
                Self::CpuFallback(_) => "cpu_fallback_other",
            }
        }

        fn strict_behavior(self) -> StrictBehavior {
            match self {
                Self::GpuOnly => StrictBehavior::Ok,
                Self::GpuWithIsland => StrictBehavior::Refuse("cpu_island"),
                Self::CpuFallback(category) => StrictBehavior::Refuse(category.as_str()),
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum StrictBehavior {
        Ok,
        Refuse(&'static str),
    }

    struct SceneSpec {
        name: &'static str,
        description: &'static str,
        build: SceneFn,
        expected: ExpectedPath,
        parity: ParityTolerance,
    }

    const SCENES: &[SceneSpec] = &[
        SceneSpec {
            name: "vector_grid",
            description: "350 rounded, stroked rects",
            build: vector_grid,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COMPLEX_EDGES,
        },
        SceneSpec {
            name: "gradients_paths",
            description: "linear/radial gradients and 24 curved SVG paths",
            build: gradients_paths,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_EDGES,
        },
        SceneSpec {
            name: "blend_basic",
            description: "Multiply, Screen, Darken and Lighten layers",
            build: blend_basic,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COMPLEX_COLOR,
        },
        SceneSpec {
            name: "text_80",
            description: "80 text nodes through the glyph atlas",
            build: text_80,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COMPLEX_TEXT,
        },
        SceneSpec {
            name: "media_images",
            description: "12 scaled images from one PNG",
            build: media_images,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COMPLEX_SAMPLING,
        },
        SceneSpec {
            name: "overlap_image_layer",
            description:
                "trailing translucent layer with overlapping images (3-pass offscreen composite)",
            build: overlap_image_layer,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_SAMPLING,
        },
        SceneSpec {
            name: "vfx_blur_layer",
            description: "layer with a GPU compute blur",
            build: vfx_blur_layer,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_SAMPLING,
        },
        SceneSpec {
            name: "vfx_hue_rotate",
            description: "layer with a GPU color effect",
            build: vfx_hue_rotate,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COLOR,
        },
        SceneSpec {
            name: "vfx_vignette",
            description: "layer with a GPU vignette filter",
            build: vfx_vignette,
            expected: ExpectedPath::GpuOnly,
            parity: PARITY_COLOR,
        },
        SceneSpec {
            name: "mixed_noise_island",
            description: "fractal noise as a bounded CPU island in a GPU frame",
            build: mixed_noise_island,
            expected: ExpectedPath::GpuWithIsland,
            parity: PARITY_COMPLEX_SAMPLING,
        },
        SceneSpec {
            name: "mixed_unsharp",
            description: "unsharp-mask layer, a whole-frame CPU fallback",
            build: mixed_unsharp,
            expected: ExpectedPath::CpuFallback(GpuFallbackCategory::UnsupportedContent),
            parity: PARITY_EXACT,
        },
        SceneSpec {
            name: "fallback_offscreen_layer",
            description: "non-trailing overlapping image layer, offscreen-composite CPU fallback",
            build: fallback_offscreen_layer,
            expected: ExpectedPath::CpuFallback(GpuFallbackCategory::OffscreenComposite),
            parity: PARITY_EXACT,
        },
    ];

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

    fn gradients_paths(input: &SceneInput) -> Scene {
        let (w, h, s) = (input.width, input.height, input.s());
        let mut nodes = vec![
            SceneNode::LinearGradient {
                x: 0.0,
                y: 0.0,
                w,
                h,
                angle_deg: 35.0 + (input.frame % 8) as f32 * 2.0,
                stops: vec![
                    GradientStop {
                        position: 0.0,
                        color: Color::rgb(12, 18, 40),
                    },
                    GradientStop {
                        position: 0.5,
                        color: Color::rgb(56, 42, 112),
                    },
                    GradientStop {
                        position: 1.0,
                        color: Color::rgb(150, 42, 96),
                    },
                ],
            },
            SceneNode::RadialGradient {
                cx: w * 0.5,
                cy: h * 0.5,
                r: h * 0.42,
                stops: vec![
                    GradientStop {
                        position: 0.0,
                        color: Color::rgba(255, 255, 255, 90),
                    },
                    GradientStop {
                        position: 1.0,
                        color: Color::rgba(255, 255, 255, 0),
                    },
                ],
            },
        ];
        for index in 0..24u32 {
            let col = index % 6;
            let row = index / 6;
            let cx = (col as f32 + 0.5) * w / 6.0 + (input.frame % 8) as f32 * s;
            let cy = (row as f32 + 0.5) * h / 4.0;
            let rx = w / 16.0;
            let ry = h / 14.0;
            let d = format!(
                "M {:.2} {:.2} C {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} C {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} Z",
                cx - rx,
                cy,
                cx - rx,
                cy - ry,
                cx + rx,
                cy - ry,
                cx + rx,
                cy,
                cx + rx,
                cy + ry,
                cx - rx,
                cy + ry,
                cx - rx,
                cy,
            );
            nodes.push(SceneNode::Path {
                d,
                fill: Some(Color::rgba(
                    (60 + col * 28) as u8,
                    (90 + row * 35) as u8,
                    (200 - col * 15) as u8,
                    170,
                )),
                stroke: Some(Color::rgba(235, 240, 255, 180)),
                stroke_width: 3.0 * s,
                opacity: 0.9,
            });
        }
        Scene { nodes }
    }

    fn blend_basic(input: &SceneInput) -> Scene {
        let s = input.s();
        let mut scene = vector_grid(input);
        scene.nodes.truncate(1);
        let modes = [
            BlendMode::Multiply,
            BlendMode::Screen,
            BlendMode::Darken,
            BlendMode::Lighten,
        ];
        for (index, mode) in modes.into_iter().enumerate() {
            let ox = (120.0 + index as f32 * 250.0 + (input.frame % 8) as f32 * 2.0) * s;
            let oy = 250.0 * s;
            let children = vec![
                rect(
                    ox,
                    oy,
                    420.0 * s,
                    420.0 * s,
                    Color::rgba((70 + index as u8 * 35).min(255), 120, 220, 205),
                    s,
                ),
                rect(
                    ox + 140.0 * s,
                    oy + 130.0 * s,
                    420.0 * s,
                    420.0 * s,
                    Color::rgba(232, (85 + index as u8 * 30).min(255), 72, 185),
                    s,
                ),
            ];
            scene.nodes.push(SceneNode::Layer {
                opacity: 1.0,
                blend_mode: mode,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children,
            });
        }
        Scene { nodes: scene.nodes }
    }

    fn overlapping_image_layer(input: &SceneInput, opacity: f32) -> SceneNode {
        let s = input.s();
        let offset = (input.frame % 8) as f32 * s;
        SceneNode::Layer {
            opacity,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![
                SceneNode::Image {
                    src: input.image.to_string(),
                    x: 120.0 * s + offset,
                    y: 140.0 * s,
                    w: 900.0 * s,
                    h: 620.0 * s,
                    fit: ImageFit::Cover,
                    opacity: 1.0,
                },
                SceneNode::Image {
                    src: input.image.to_string(),
                    x: 430.0 * s + offset,
                    y: 300.0 * s,
                    w: 900.0 * s,
                    h: 620.0 * s,
                    fit: ImageFit::Cover,
                    opacity: 1.0,
                },
            ],
        }
    }

    fn overlap_image_layer(input: &SceneInput) -> Scene {
        let mut scene = vector_grid(input);
        scene.nodes.truncate(1);
        scene.nodes.push(overlapping_image_layer(input, 0.85));
        scene
    }

    fn fallback_offscreen_layer(input: &SceneInput) -> Scene {
        let s = input.s();
        let mut scene = vector_grid(input);
        scene.nodes.truncate(1);
        scene.nodes.push(overlapping_image_layer(input, 0.8));
        // Keep the overlapping layer away from the trailing position so the
        // backend reports the whole-frame offscreen-composite fallback.
        scene.nodes.push(rect(
            80.0 * s,
            80.0 * s,
            260.0 * s,
            150.0 * s,
            Color::rgb(240, 235, 220),
            s,
        ));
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

    fn vfx_vignette(input: &SceneInput) -> Scene {
        layer_with(
            input,
            vec![SceneFilter::Vignette {
                offset: 0.35,
                darkness: 0.65,
                roundness: 0.5,
            }],
        )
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
        scenes: Vec<&'static SceneSpec>,
        out: Option<PathBuf>,
    }

    fn parse_resolution(value: &str) -> Result<(String, u32, u32), String> {
        let preset = match value.to_ascii_lowercase().as_str() {
            "720p" => Some((1280, 720)),
            "1080p" => Some((1920, 1080)),
            "4k" | "2160p" => Some((3840, 2160)),
            _ => None,
        };
        if let Some((w, h)) = preset {
            return Ok((value.to_ascii_lowercase(), w, h));
        }
        let (w, h) = value
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .filter(|&(w, h): &(u32, u32)| w > 0 && h > 0)
            .ok_or_else(|| format!("invalid resolution '{value}' (use 720p, 1080p, 4k or WxH)"))?;
        Ok((format!("{w}x{h}"), w, h))
    }

    fn parse_options(args: &[String]) -> Result<Options, String> {
        let mut options = Options {
            frames: 30,
            runs: 5,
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
                                .find(|spec| spec.name == name.trim())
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
        frame_times_scope: &'static str,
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
        profile: ProfilingSummary,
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
        /// Per-pair warm FPS ratio: GPU FPS / CPU FPS.
        paired_speedups: Vec<f64>,
        /// Median of `paired_speedups`.
        median_paired_speedup: f64,
        /// Geometric mean of `paired_speedups`.
        speedup_geomean: f64,
        /// 95% confidence interval on the geometric mean speedup (Student t on
        /// paired log ratios), when there are at least two pairs.
        speedup_ci95: Option<[f64; 2]>,
        gpu_frame_coverage: f64,
        /// Bounded CPU-island pixels divided by all pixels rendered by warm GPU runs.
        cpu_island_pixel_share: f64,
        /// `gpu_faster` or `cpu_faster` only with at least five warm pairs and a
        /// 95% speedup interval clearing a 5% margin; otherwise `inconclusive`.
        verdict: &'static str,
    }

    #[derive(Serialize)]
    struct ParityFrame {
        frame: u32,
        mean_abs_diff: f64,
        max_channel_diff: u8,
        outlier_fraction: f64,
    }

    #[derive(Serialize)]
    struct ParityReport {
        frames: Vec<ParityFrame>,
        tolerance_mean_abs_diff: f64,
        tolerance_outlier_above: u8,
        tolerance_outlier_fraction: f64,
        tolerance_rationale: &'static str,
        worst_mean_abs_diff: f64,
        worst_outlier_fraction: f64,
        passed: bool,
    }

    #[derive(Serialize)]
    struct StrictGpuCheck {
        expected: String,
        observed: String,
        detail: String,
        passed: bool,
    }

    #[derive(Serialize)]
    struct Gates {
        coverage_passed: bool,
        parity_passed: bool,
        strict_gpu_passed: bool,
        passed: bool,
        failures: Vec<String>,
        parity: ParityReport,
        strict_gpu: StrictGpuCheck,
    }

    #[derive(Serialize)]
    struct Case {
        scene: &'static str,
        description: &'static str,
        expected_path: &'static str,
        resolution: String,
        width: u32,
        height: u32,
        runs: Vec<Run>,
        summary: Summary,
        gates: Gates,
    }

    #[derive(Serialize)]
    struct Artifact {
        metadata: Metadata,
        all_gates_passed: bool,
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

    fn median_of(mut values: Vec<f64>) -> f64 {
        if values.is_empty() {
            return 0.0;
        }
        values.sort_by(f64::total_cmp);
        let n = values.len();
        if n % 2 == 1 {
            values[n / 2]
        } else {
            (values[n / 2 - 1] + values[n / 2]) / 2.0
        }
    }

    /// Two-sided 95% Student-t critical value.
    fn t_critical_95(degrees_of_freedom: usize) -> f64 {
        const TABLE: [f64; 30] = [
            12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179,
            2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064,
            2.060, 2.056, 2.052, 2.048, 2.045, 2.042,
        ];
        match degrees_of_freedom {
            0 => f64::INFINITY,
            1..=30 => TABLE[degrees_of_freedom - 1],
            _ => 2.042,
        }
    }

    fn summarize(runs: &[Run], width: u32, height: u32) -> Summary {
        let warm = |backend: &str| -> Vec<f64> {
            runs.iter()
                .filter(|run| run.phase == "warm" && run.backend == backend)
                .map(|run| run.fps)
                .collect()
        };
        let cpu = Range::of(warm("cpu"));
        let gpu = Range::of(warm("wgpu"));

        let warm_gpu_runs: Vec<&Run> = runs
            .iter()
            .filter(|run| run.phase == "warm" && run.backend == "wgpu")
            .collect();
        let warm_cpu_runs: Vec<&Run> = runs
            .iter()
            .filter(|run| run.phase == "warm" && run.backend == "cpu")
            .collect();
        let paired_speedups: Vec<f64> = warm_gpu_runs
            .iter()
            .filter_map(|gpu_run| {
                warm_cpu_runs
                    .iter()
                    .find(|run| run.run == gpu_run.run)
                    .map(|cpu_run| gpu_run.fps / cpu_run.fps)
            })
            .collect();
        let median_paired_speedup = median_of(paired_speedups.clone());
        let mut logs: Vec<f64> = paired_speedups.iter().map(|ratio| ratio.ln()).collect();
        let log_mean = if logs.is_empty() {
            0.0
        } else {
            logs.iter().sum::<f64>() / logs.len() as f64
        };
        let speedup_geomean = log_mean.exp();
        let speedup_ci95 = if logs.len() >= 2 {
            let variance = logs
                .iter()
                .map(|value| (value - log_mean).powi(2))
                .sum::<f64>()
                / (logs.len() - 1) as f64;
            let half_width =
                t_critical_95(logs.len() - 1) * variance.sqrt() / (logs.len() as f64).sqrt();
            logs.sort_by(f64::total_cmp);
            Some([(log_mean - half_width).exp(), (log_mean + half_width).exp()])
        } else {
            None
        };

        let (gpu_frames, fallback, island_pixels) = warm_gpu_runs
            .iter()
            .filter_map(|run| run.gpu.as_ref())
            .fold((0u64, 0u64, 0u64), |(g, f, p), details| {
                (
                    g + details.gpu_frames,
                    f + details.cpu_fallback_frames,
                    p + details.cpu_island_pixels,
                )
            });
        let coverage = gpu_frames as f64 / (gpu_frames + fallback).max(1) as f64;
        let total_pixels = warm_gpu_runs
            .iter()
            .map(|run| u64::from(run.frames) * u64::from(width) * u64::from(height))
            .sum::<u64>()
            .max(1);
        let island_share = island_pixels as f64 / total_pixels as f64;

        let verdict = match speedup_ci95 {
            Some([low, _high])
                if paired_speedups.len() >= MIN_PAIRS_FOR_VERDICT && low > 1.0 + VERDICT_MARGIN =>
            {
                "gpu_faster"
            }
            Some([_, high])
                if paired_speedups.len() >= MIN_PAIRS_FOR_VERDICT
                    && high < 1.0 / (1.0 + VERDICT_MARGIN) =>
            {
                "cpu_faster"
            }
            _ => "inconclusive",
        };
        Summary {
            median_speedup: gpu.median / cpu.median,
            cpu_warm_fps: cpu,
            gpu_warm_fps: gpu,
            paired_speedups,
            median_paired_speedup,
            speedup_geomean,
            speedup_ci95,
            gpu_frame_coverage: coverage,
            cpu_island_pixel_share: island_share,
            verdict,
        }
    }

    fn check_coverage(
        expected: ExpectedPath,
        runs: &[Run],
        frames: u32,
        failures: &mut Vec<String>,
    ) {
        for run in runs.iter().filter(|run| run.backend == "wgpu") {
            let Some(gpu) = run.gpu.as_ref() else {
                failures.push(format!(
                    "{} run {}: missing GPU telemetry",
                    run.phase, run.run
                ));
                continue;
            };
            let label = format!("{} run {}", run.phase, run.run);
            if run.frames != frames {
                failures.push(format!(
                    "{label}: rendered {} frames, expected {frames}",
                    run.frames
                ));
            }
            match expected {
                ExpectedPath::GpuOnly => {
                    if gpu.gpu_frames != u64::from(frames)
                        || gpu.cpu_fallback_frames != 0
                        || gpu.fallback.total() != 0
                        || gpu.cpu_island_frames != 0
                    {
                        failures.push(format!(
                            "{label}: expected all {frames} frames on GPU without islands; got gpu_frames={}, cpu_fallback_frames={}, fallback_total={}, cpu_island_frames={}",
                            gpu.gpu_frames,
                            gpu.cpu_fallback_frames,
                            gpu.fallback.total(),
                            gpu.cpu_island_frames
                        ));
                    }
                }
                ExpectedPath::GpuWithIsland => {
                    if gpu.gpu_frames != u64::from(frames)
                        || gpu.cpu_fallback_frames != 0
                        || gpu.fallback.total() != 0
                        || gpu.cpu_island_frames == 0
                    {
                        failures.push(format!(
                            "{label}: expected all {frames} frames on GPU with a bounded CPU island; got gpu_frames={}, cpu_fallback_frames={}, fallback_total={}, cpu_island_frames={}",
                            gpu.gpu_frames,
                            gpu.cpu_fallback_frames,
                            gpu.fallback.total(),
                            gpu.cpu_island_frames
                        ));
                    }
                }
                ExpectedPath::CpuFallback(category) => {
                    if gpu.gpu_frames != 0
                        || gpu.cpu_fallback_frames != u64::from(frames)
                        || gpu.fallback.total() != u64::from(frames)
                        || gpu.fallback.get(category) != u64::from(frames)
                    {
                        failures.push(format!(
                            "{label}: expected all {frames} frames to fall back to CPU as {category}; got gpu_frames={}, cpu_fallback_frames={}, fallback={:?}",
                            gpu.gpu_frames, gpu.cpu_fallback_frames, gpu.fallback
                        ));
                    }
                }
            }
        }
    }

    fn verify_parity(
        cpu: &TinySkiaBackend,
        gpu: &WgpuBackend,
        work: &Workload,
        tolerance: ParityTolerance,
    ) -> Result<ParityReport, String> {
        let mut frames = vec![0, work.frames / 2, work.frames.saturating_sub(1)];
        frames.sort_unstable();
        frames.dedup();
        let mut checked = Vec::with_capacity(frames.len());
        for frame in frames {
            let scene = work.scene(frame);
            let config = work.config(frame);
            let expected = cpu
                .render_frame(&scene, &config)
                .map_err(|error| format!("CPU parity render failed at frame {frame}: {error}"))?;
            let actual = gpu
                .render_frame(&scene, &config)
                .map_err(|error| format!("GPU parity render failed at frame {frame}: {error}"))?;
            if expected.dimensions() != actual.dimensions() {
                return Err(format!(
                    "parity dimensions differ at frame {frame}: CPU {:?}, GPU {:?}",
                    expected.dimensions(),
                    actual.dimensions()
                ));
            }
            let expected_raw = expected.as_raw();
            let actual_raw = actual.as_raw();
            let mut total_queue: u64 = 0;
            let mut max_channel_diff = 0u8;
            let mut outlier_pixels = 0u64;
            for (expected_pixel, actual_pixel) in
                expected_raw.chunks_exact(4).zip(actual_raw.chunks_exact(4))
            {
                let mut pixel_worst = 0u8;
                for (a, b) in expected_pixel.iter().zip(actual_pixel) {
                    let diff = a.abs_diff(*b);
                    total_queue += u64::from(diff);
                    pixel_worst = pixel_worst.max(diff);
                }
                max_channel_diff = max_channel_diff.max(pixel_worst);
                if pixel_worst > tolerance.outlier_above {
                    outlier_pixels += 1;
                }
            }
            let pixel_count = expected_raw.len().max(4) / 4;
            let mean_abs_diff = total_queue as f64 / expected_raw.len().max(1) as f64;
            let outlier_fraction = outlier_pixels as f64 / pixel_count as f64;
            checked.push(ParityFrame {
                frame,
                mean_abs_diff,
                max_channel_diff,
                outlier_fraction,
            });
        }
        let worst_mean_abs_diff = checked
            .iter()
            .map(|entry| entry.mean_abs_diff)
            .fold(0.0, f64::max);
        let worst_outlier_fraction = checked
            .iter()
            .map(|entry| entry.outlier_fraction)
            .fold(0.0, f64::max);
        Ok(ParityReport {
            passed: checked.iter().all(|entry| {
                entry.mean_abs_diff <= tolerance.mean
                    && entry.outlier_fraction <= tolerance.outlier_fraction
            }),
            frames: checked,
            tolerance_mean_abs_diff: tolerance.mean,
            tolerance_outlier_above: tolerance.outlier_above,
            tolerance_outlier_fraction: tolerance.outlier_fraction,
            tolerance_rationale: tolerance.rationale,
            worst_mean_abs_diff,
            worst_outlier_fraction,
        })
    }

    fn verify_strict_gpu(
        strict_gpu: &WgpuBackend,
        work: &Workload,
        expected: ExpectedPath,
    ) -> StrictGpuCheck {
        let result = strict_gpu.render_frame(&work.scene(0), &work.config(0));
        let (expected_label, observed, detail, passed) = match expected.strict_behavior() {
            StrictBehavior::Ok => {
                let (observed, detail, passed) = match result {
                    Ok(_) => (
                        "ok".to_string(),
                        "frame rendered in strict GPU mode".into(),
                        true,
                    ),
                    Err(error) => ("error".to_string(), error.to_string(), false),
                };
                ("ok".to_string(), observed, detail, passed)
            }
            StrictBehavior::Refuse(marker) => {
                let (observed, detail, passed) = match result {
                    Err(error) => {
                        let detail = error.to_string();
                        let passed = detail.contains(marker) && detail.contains("strict GPU mode");
                        (
                            if passed { "refused" } else { "error" }.to_string(),
                            detail,
                            passed,
                        )
                    }
                    Ok(_) => (
                        "rendered".to_string(),
                        "frame rendered despite strict GPU mode".into(),
                        false,
                    ),
                };
                (format!("refuse:{marker}"), observed, detail, passed)
            }
        };
        StrictGpuCheck {
            expected: expected_label,
            observed,
            detail,
            passed,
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
            frame_times_scope:
                "GPU: per-frame render_stream latency; CPU: per-frame worker service time, not wall-clock latency",
            gpu_path: "WgpuBackend::render_stream (the CLI --backend gpu path), RGBA readback",
            cpu_reference:
                "TinySkiaBackend::new().render_frame, frames in parallel on cpu_threads threads \
                            (like --backend native, system font loaded)",
            encode: "not measured: frames are read back and dropped",
            hardware_utilization: None,
            hardware_utilization_note:
                "not measured: needs vendor tooling; use gpu_frame_coverage \
                                        and gpu_exec_p50_ms instead",
        };
        if metadata.build_profile == "debug" {
            eprintln!("gpu_profile: debug build; pass --release for representative numbers");
        }
        let strict_gpu = WgpuBackend::new()
            .map_err(|error| format!("GPU backend unavailable: {error}"))?
            .with_strict_gpu(true);
        let parity_gpu =
            WgpuBackend::new().map_err(|error| format!("GPU backend unavailable: {error}"))?;

        let mut cases = Vec::new();
        let mut all_gates_passed = true;
        for (resolution, width, height) in &options.resolutions {
            for spec in &options.scenes {
                let work = Workload {
                    build: spec.build,
                    width: *width,
                    height: *height,
                    frames: options.frames,
                    image: &image,
                };
                let mut runs = Vec::new();

                let cpu = TinySkiaBackend::new();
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

                let mut failures = Vec::new();
                check_coverage(spec.expected, &runs, options.frames, &mut failures);
                let coverage_passed = failures.is_empty();

                let parity_cpu = TinySkiaBackend::new();
                let parity = verify_parity(&parity_cpu, &parity_gpu, &work, spec.parity)?;
                if !parity.passed {
                    failures.push(format!(
                        "parity failed: worst mean abs diff {:.3} (tolerance {:.3}), worst outlier fraction {:.4} (tolerance {:.4} above channel diff {})",
                        parity.worst_mean_abs_diff,
                        parity.tolerance_mean_abs_diff,
                        parity.worst_outlier_fraction,
                        parity.tolerance_outlier_fraction,
                        parity.tolerance_outlier_above
                    ));
                }
                let strict_gpu_check = verify_strict_gpu(&strict_gpu, &work, spec.expected);
                if !strict_gpu_check.passed {
                    failures.push(format!(
                        "strict GPU check failed: expected {}, observed {} ({})",
                        strict_gpu_check.expected,
                        strict_gpu_check.observed,
                        strict_gpu_check.detail
                    ));
                }
                let gates = Gates {
                    coverage_passed,
                    parity_passed: parity.passed,
                    strict_gpu_passed: strict_gpu_check.passed,
                    passed: failures.is_empty(),
                    failures,
                    parity,
                    strict_gpu: strict_gpu_check,
                };
                all_gates_passed &= gates.passed;

                let summary = summarize(&runs, *width, *height);
                eprintln!(
                    "{resolution:>6} {:<26} cpu {:>7.1} fps  gpu {:>7.1} fps  x{:<5.2} coverage {:>5.1}%  gates {}  {}",
                    spec.name,
                    summary.cpu_warm_fps.median,
                    summary.gpu_warm_fps.median,
                    summary.median_speedup,
                    summary.gpu_frame_coverage * 100.0,
                    if gates.passed { "pass" } else { "FAIL" },
                    summary.verdict,
                );
                for failure in &gates.failures {
                    eprintln!("  gate failure: {failure}");
                }
                cases.push(Case {
                    scene: spec.name,
                    description: spec.description,
                    expected_path: spec.expected.label(),
                    resolution: resolution.clone(),
                    width: *width,
                    height: *height,
                    runs,
                    summary,
                    gates,
                });
            }
        }
        let _ = std::fs::remove_dir_all(&scratch);

        let artifact = Artifact {
            metadata,
            all_gates_passed,
            cases,
        };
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
        if !all_gates_passed {
            return Err("one or more correctness/coverage gates failed; see the artifact".into());
        }
        Ok(())
    }
}
