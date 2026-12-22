//! Video streaming coordinator: dispatches ordered RGBA frames to the built-in native encoder
//! (pure-Rust H.264/MP4, VideoToolbox H.264/HEVC on macOS) or, with the optional `ffmpeg-cli`
//! feature, to an external FFmpeg process.

use super::*;

/// Render a bounded window of parallel frames and stream them into the selected video encoder.
///
/// Uses the built-in encoder. Builds with the optional `ffmpeg-cli` feature may instead use an
/// external FFmpeg process, see [`EncoderBackend`]. Codecs the selected backend cannot produce are
/// rejected with an error rather than substituted.
pub fn render_to_video<F, B>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: F,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Scene + Send + Sync,
{
    render_to_video_fallible(backend, config, |frame| {
        Ok::<Scene, std::convert::Infallible>(scene_fn(frame))
    })
}

/// Legacy name of [`render_to_video`], kept for source compatibility.
pub fn render_to_ffmpeg_pipe<F, B>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: F,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Scene + Send + Sync,
{
    render_to_video(backend, config, scene_fn)
}

/// Legacy name of [`render_to_video_fallible`], kept for source compatibility.
pub fn render_to_ffmpeg_pipe_fallible<F, B, E>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: F,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    render_to_video_fallible(backend, config, scene_fn)
}

/// Render a bounded window of parallel frames while streaming ordered RGBA to a video encoder.
///
/// # Pipeline
/// ```text
/// bounded render window → ordered RGBA frames → FrameSink (native encoder, or FFmpeg stdin with `ffmpeg-cli`)
/// ```
///
/// Scene generation errors are annotated with the frame number and propagated
/// before rasterization. This is intended for script-backed compositions and
/// other dynamic scene sources that can fail while evaluating a frame.
pub fn render_to_video_fallible<F, B, E>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: F,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    let parent = config
        .output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix = config
        .output
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| format!(".{extension}"))
        .unwrap_or_default();
    let temporary_output = tempfile::Builder::new()
        .prefix(".rust-motion-render-")
        .suffix(&suffix)
        .tempfile_in(parent)
        .map_err(|error| {
            RasterError::ImageEncode(format!(
                "Failed to create temporary output beside {}: {error}",
                config.output.display()
            ))
        })?;
    let mut temporary_config = config.clone();
    temporary_config.output = temporary_output.path().to_path_buf();

    render_pipe_to_path(backend, &temporary_config, scene_fn)?;

    if let Ok(metadata) = std::fs::metadata(&config.output) {
        temporary_output
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(|error| {
                RasterError::ImageEncode(format!(
                    "Failed to preserve output permissions for {}: {error}",
                    config.output.display()
                ))
            })?;
    }
    temporary_output.as_file().sync_all().map_err(|error| {
        RasterError::ImageEncode(format!("Failed to flush rendered output: {error}"))
    })?;
    temporary_output.persist(&config.output).map_err(|error| {
        RasterError::ImageEncode(format!(
            "Failed to atomically replace {}: {error}",
            config.output.display()
        ))
    })?;
    Ok(())
}

fn render_pipe_to_path<F, B, E>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: F,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    let width = config.width;
    let height = config.height;
    let (output_width, output_height) = config.output_dimensions()?;
    let fps = config.fps;
    let total = config.duration_in_frames;
    let started = Instant::now();
    let backend_stats_before = backend.render_stats();

    validate_pipe_config(config)?;
    config.control.check(started)?;
    let output_preexisted = config.output.exists();

    let concurrency = config.concurrency.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    if concurrency == 0 {
        return Err(RasterError::Init(
            "Render concurrency must be greater than zero".into(),
        ));
    }

    let render_native = || {
        render_with_native_h264(
            backend,
            config,
            &scene_fn,
            concurrency,
            width,
            height,
            output_width,
            output_height,
            fps,
            total,
            started,
            output_preexisted,
        )
    };
    if config.codec == VideoCodec::Lossless {
        if matches!(config.encoder_backend, EncoderBackend::Ffmpeg) {
            return Err(RasterError::Init(
                "the built-in lossless RMLC codec cannot use the FFmpeg encoder backend; \
                 use the native backend"
                    .into(),
            ));
        }
        render_with_native_rmlc(
            backend,
            config,
            &scene_fn,
            concurrency,
            width,
            height,
            output_width,
            output_height,
            fps,
            total,
            started,
            output_preexisted,
        )?;
    } else {
        match config.encoder_backend {
            EncoderBackend::Native => render_native()?,
            EncoderBackend::Ffmpeg => {
                #[cfg(feature = "ffmpeg-cli")]
                {
                    let ffmpeg = spawn_ffmpeg(config).map_err(|e| {
                        RasterError::Init(format!(
                            "Failed to spawn FFmpeg: {e}\nIs ffmpeg installed?"
                        ))
                    })?;
                    render_with_ffmpeg(
                        ffmpeg,
                        backend,
                        config,
                        &scene_fn,
                        concurrency,
                        width,
                        height,
                        output_width,
                        output_height,
                        fps,
                        total,
                        started,
                        output_preexisted,
                    )?;
                }
                #[cfg(not(feature = "ffmpeg-cli"))]
                return Err(RasterError::Init(
                    "the FFmpeg encoder backend is not available: this build of rust-motion was \
                 compiled without the optional `ffmpeg-cli` feature. Use the built-in encoder \
                 (`--encoder native`) or rebuild with `--features ffmpeg-cli`."
                        .into(),
                ));
            }
            EncoderBackend::Auto => {
                #[cfg(feature = "ffmpeg-cli")]
                match spawn_ffmpeg(config) {
                    Ok(ffmpeg) => {
                        render_with_ffmpeg(
                            ffmpeg,
                            backend,
                            config,
                            &scene_fn,
                            concurrency,
                            width,
                            height,
                            output_width,
                            output_height,
                            fps,
                            total,
                            started,
                            output_preexisted,
                        )?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        tracing::info!(
                            codec = ?config.codec,
                            "FFmpeg not found; using the built-in native encoder"
                        );
                        render_native()?;
                    }
                    Err(e) => {
                        return Err(RasterError::Init(format!(
                            "Failed to spawn FFmpeg: {e}\nIs ffmpeg installed?"
                        )));
                    }
                }
                #[cfg(not(feature = "ffmpeg-cli"))]
                render_native()?;
            }
        }
    }

    let capabilities = backend.capabilities();
    let backend_stats = backend.render_stats().delta_since(backend_stats_before);
    config.control.report_diagnostics(RenderDiagnostics {
        backend: if capabilities.browser_runtime {
            "browser"
        } else if capabilities.gpu_accelerated {
            "gpu"
        } else {
            "native"
        },
        gpu_frames: backend_stats.gpu_frames,
        cpu_fallback_frames: backend_stats.cpu_fallback_frames,
        fallback_reason: None,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        encoded_frames: total,
        output_width,
        output_height,
        fps,
        texture_cache_hits: backend_stats.texture_cache_hits,
        texture_cache_misses: backend_stats.texture_cache_misses,
        video_decode_ms: backend_stats.video_decode_ns as f64 / 1_000_000.0,
        texture_upload_ms: backend_stats.texture_upload_ns as f64 / 1_000_000.0,
        gpu_submit_readback_ms: backend_stats.gpu_submit_readback_ns as f64 / 1_000_000.0,
        browser_frame_ms: backend_stats.browser_frame_ns as f64 / 1_000_000.0,
    });

    Ok(())
}

pub(super) fn render_frames_into_sink<F, B, E, S>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: &F,
    concurrency: usize,
    width: u32,
    height: u32,
    fps: f64,
    total: u32,
    started: Instant,
    sink: &mut S,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
    S: FrameSink,
{
    if backend.supports_streaming() {
        backend.render_stream(
            total,
            &|frame| {
                config.control.check(started)?;
                let composition_frame = config.start_frame + frame * config.frame_step;
                scene_fn(composition_frame).map_err(|error| RasterError::Frame {
                    frame: composition_frame,
                    reason: error.to_string(),
                })
            },
            &|frame| {
                let composition_frame = config.start_frame + frame * config.frame_step;
                FrameConfig::new(width, height, composition_frame, fps)
            },
            sink,
        )
    } else if backend.capabilities().browser_runtime {
        for frame in 0..total {
            config.control.check(started)?;
            let composition_frame = config.start_frame + frame * config.frame_step;
            let scene = scene_fn(composition_frame).map_err(|error| RasterError::Frame {
                frame: composition_frame,
                reason: error.to_string(),
            })?;
            let frame_cfg = FrameConfig::new(width, height, composition_frame, fps);
            let image = backend.render_frame(&scene, &frame_cfg)?;
            config.control.check(started)?;
            let rgba = image.into_raw();
            sink.consume(frame, &rgba)?;
        }
        Ok(())
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(concurrency)
            .build()
            .map_err(|e| RasterError::Init(format!("Rayon pool error: {e}")))?;

        stream_ordered_frames(
            &pool,
            total,
            concurrency,
            |frame| {
                config.control.check(started)?;
                let composition_frame = config.start_frame + frame * config.frame_step;
                let scene = scene_fn(composition_frame).map_err(|error| RasterError::Frame {
                    frame: composition_frame,
                    reason: error.to_string(),
                })?;
                let frame_cfg = FrameConfig::new(width, height, composition_frame, fps);
                let img = backend.render_frame(&scene, &frame_cfg)?;
                config.control.check(started)?;
                Ok(img.into_raw())
            },
            |frame, rgba| sink.consume(frame, &rgba),
        )
    }
}

fn render_with_native_h264<F, B, E>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: &F,
    concurrency: usize,
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
    fps: f64,
    total: u32,
    started: Instant,
    output_preexisted: bool,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    let mut sink = NativeH264FrameSink::new(config, output_width, output_height, started)?;
    let render_result = render_frames_into_sink(
        backend,
        config,
        scene_fn,
        concurrency,
        width,
        height,
        fps,
        total,
        started,
        &mut sink,
    );
    if let Err(error) = render_result {
        drop(sink);
        remove_failed_output(&config.output, output_preexisted);
        return Err(error);
    }
    if let Err(error) = sink.finish() {
        remove_failed_output(&config.output, output_preexisted);
        return Err(error);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_with_native_rmlc<F, B, E>(
    backend: &B,
    config: &PipeConfig,
    scene_fn: &F,
    concurrency: usize,
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
    fps: f64,
    total: u32,
    started: Instant,
    output_preexisted: bool,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    let mut sink = NativeLosslessFrameSink::new(config, output_width, output_height, started)?;
    let render_result = render_frames_into_sink(
        backend,
        config,
        scene_fn,
        concurrency,
        width,
        height,
        fps,
        total,
        started,
        &mut sink,
    );
    if let Err(error) = render_result {
        drop(sink);
        remove_failed_output(&config.output, output_preexisted);
        return Err(error);
    }
    if let Err(error) = sink.finish() {
        remove_failed_output(&config.output, output_preexisted);
        return Err(error);
    }
    Ok(())
}

pub(super) fn remove_failed_output(path: &Path, preexisted: bool) {
    if !preexisted && path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

/// Legacy name of [`render_web_to_video_fallible`], kept for source compatibility.
pub fn render_web_to_ffmpeg_pipe_fallible(
    backend: &crate::web_backend::BrowserFrameBackend,
    config: &PipeConfig,
    props: serde_json::Value,
) -> Result<(), RasterError> {
    render_web_to_video_fallible(backend, config, props)
}

/// Export browser-rendered frames through the shared video pipeline.
pub fn render_web_to_video_fallible(
    backend: &crate::web_backend::BrowserFrameBackend,
    config: &PipeConfig,
    props: serde_json::Value,
) -> Result<(), RasterError> {
    backend.set_props(props)?;
    // Match the shared streaming window to the persistent browser worker pool.
    // Each worker serializes its own protocol requests, while distinct workers
    // can render different frames concurrently like Remotion's pages.
    let serial_config;
    let config = if config.concurrency.is_none() {
        serial_config = config.clone().with_concurrency(backend.worker_count());
        &serial_config
    } else {
        config
    };
    render_to_video_fallible(backend, config, |_| {
        Ok::<Scene, std::convert::Infallible>(Scene::new())
    })
}
