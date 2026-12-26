//! PNG-sequence render modes (sequential and Rayon-parallel) and single-frame helpers.

use super::*;

// ── Mode 1: Sequential PNG ───────────────────────────────────────────────────

/// Render all frames sequentially to PNG files.
///
/// Each frame is rendered in order and saved as `frame_000001.png`, etc.
/// Simple and debuggable, but slow for large frame counts.
///
/// The backend holds the warnings of the render afterwards: see
/// [`RasterizerBackend::take_warnings`].
pub fn render_all_frames<F>(
    backend: &dyn RasterizerBackend,
    config: &NativeRenderConfig,
    scene_fn: F,
) -> Result<Vec<PathBuf>, RasterError>
where
    F: FnMut(u32) -> Scene,
{
    render_all_frames_with_control(backend, config, &RenderControl::new(), scene_fn)
}

/// [`render_all_frames`] under a [`RenderControl`]: it can be cancelled or timed out, reports
/// progress and warnings, and sends one completion record once every file is written. A render
/// that stops early leaves the files already written.
pub fn render_all_frames_with_control<F>(
    backend: &dyn RasterizerBackend,
    config: &NativeRenderConfig,
    control: &RenderControl,
    mut scene_fn: F,
) -> Result<Vec<PathBuf>, RasterError>
where
    F: FnMut(u32) -> Scene,
{
    let started = Instant::now();
    control.check(started)?;
    std::fs::create_dir_all(&config.output_dir)?;
    let stats_before = backend.render_stats();
    backend.take_warnings();

    let total = config.duration_in_frames;
    let mut paths = Vec::with_capacity(total as usize);

    for frame in 0..total {
        control.check(started)?;
        let scene = scene_fn(frame);
        let frame_config = FrameConfig::new(config.width, config.height, frame, config.fps);
        let mut img = backend.render_frame(&scene, &frame_config)?;

        let path = config
            .output_dir
            .join(format!("frame_{:06}.png", frame + 1));
        crate::demultiply_alpha(&mut img);
        img.save(&path)
            .map_err(|e| RasterError::ImageEncode(e.to_string()))?;
        paths.push(path);
        if let Some(callback) = &control.progress {
            callback(RenderProgress {
                completed_frames: frame + 1,
                total_frames: total,
                frame,
            });
        }
    }

    control.report_completion(
        backend,
        stats_before,
        started,
        total,
        (config.width, config.height),
        config.fps,
    );
    control.report_warnings(backend);
    Ok(paths)
}

// ── Mode 2: Parallel PNG ─────────────────────────────────────────────────────

/// Render all frames in parallel using Rayon, then write PNGs.
///
/// Frames are rendered concurrently across all available CPU cores.
/// Requires `backend` to implement `Send + Sync`.
///
/// # Performance
/// On a machine with N cores, this is roughly N× faster than sequential
/// for the rasterization step. Each worker writes its indexed PNG immediately,
/// so peak image memory is bounded by the worker count rather than frame count.
///
/// The backend holds the warnings of the render afterwards: see
/// [`RasterizerBackend::take_warnings`].
pub fn render_parallel<F, B>(
    backend: &B,
    config: &NativeRenderConfig,
    scene_fn: F,
) -> Result<Vec<PathBuf>, RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Scene + Send + Sync,
{
    render_parallel_with_control(backend, config, &RenderControl::new(), scene_fn)
}

/// [`render_parallel`] under a [`RenderControl`]: it can be cancelled or timed out, reports
/// progress and warnings, and sends one completion record once every file is written. A render
/// that stops early leaves the files already written.
pub fn render_parallel_with_control<F, B>(
    backend: &B,
    config: &NativeRenderConfig,
    control: &RenderControl,
    scene_fn: F,
) -> Result<Vec<PathBuf>, RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Scene + Send + Sync,
{
    let started = Instant::now();
    control.check(started)?;
    std::fs::create_dir_all(&config.output_dir)?;
    let stats_before = backend.render_stats();
    backend.take_warnings();

    let width = config.width;
    let height = config.height;
    let fps = config.fps;
    let total = config.duration_in_frames;
    let dir = &config.output_dir;

    // Configure Rayon thread pool if explicit concurrency was requested
    let pool = match config.concurrency {
        Some(n) => rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .map_err(|e| RasterError::Init(format!("Failed to build thread pool: {e}")))?,
        None => rayon::ThreadPoolBuilder::new()
            .build()
            .map_err(|e| RasterError::Init(format!("Failed to build thread pool: {e}")))?,
    };

    // Held while progress is reported, so that the completed counts arrive in order.
    let completed = std::sync::Mutex::new(0);

    pool.install(|| {
        (0..total).into_par_iter().try_for_each(|frame| {
            control.check(started)?;
            let scene = scene_fn(frame);
            let frame_cfg = FrameConfig::new(width, height, frame, fps);
            let mut img = backend.render_frame(&scene, &frame_cfg)?;
            crate::demultiply_alpha(&mut img);
            let path = dir.join(format!("frame_{:06}.png", frame + 1));
            img.save(&path)
                .map_err(|e| RasterError::ImageEncode(e.to_string()))?;
            if let Some(callback) = &control.progress {
                let mut completed = completed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *completed += 1;
                callback(RenderProgress {
                    completed_frames: *completed,
                    total_frames: total,
                    frame,
                });
            }
            Ok::<(), RasterError>(())
        })
    })?;

    let paths = (0..total)
        .map(|frame| dir.join(format!("frame_{:06}.png", frame + 1)))
        .collect();

    control.report_completion(backend, stats_before, started, total, (width, height), fps);
    control.report_warnings(backend);
    Ok(paths)
}

/// Save a single rendered frame to disk.
///
/// `img` is a frame as a backend returns it, with premultiplied alpha; the file gets straight
/// alpha.
pub fn save_frame(img: &RgbaImage, path: &Path) -> Result<(), RasterError> {
    let mut straight = img.clone();
    crate::demultiply_alpha(&mut straight);
    straight
        .save(path)
        .map_err(|e| RasterError::ImageEncode(e.to_string()))
}

// ── Benchmark helper ─────────────────────────────────────────────────────────

/// Render a single frame and return elapsed time (for benchmarking).
pub fn render_frame_timed(
    backend: &dyn RasterizerBackend,
    scene: &Scene,
    config: &FrameConfig,
) -> Result<(RgbaImage, std::time::Duration), RasterError> {
    let start = std::time::Instant::now();
    let img = backend.render_frame(scene, config)?;
    Ok((img, start.elapsed()))
}
