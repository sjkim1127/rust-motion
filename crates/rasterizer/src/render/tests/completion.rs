//! One completion record per render, whatever its backend and output.

use super::*;
use std::sync::atomic::AtomicU64;

/// A control that keeps every completion record sent to its diagnostics callback.
fn recording_control() -> (RenderControl, Arc<Mutex<Vec<RenderDiagnostics>>>) {
    let records = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&records);
    let control =
        RenderControl::new().with_diagnostics(move |record| captured.lock().unwrap().push(record));
    (control, records)
}

fn only_record(records: &Mutex<Vec<RenderDiagnostics>>) -> RenderDiagnostics {
    let records = std::mem::take(&mut *records.lock().unwrap());
    let [record] = records.as_slice() else {
        panic!("expected one completion record, got {records:?}");
    };
    record.clone()
}

fn still_record<B: RasterizerBackend>(
    backend: &B,
    (width, height): (u32, u32),
    output: &Path,
    format: StillImageFormat,
    scale: f64,
) -> RenderDiagnostics {
    let (control, records) = recording_control();
    render_still_fallible_scaled(
        backend,
        width,
        height,
        24.0,
        7,
        output,
        format,
        &control,
        scale,
        |frame| Ok::<_, std::convert::Infallible>(solid_scene(Color::rgb(1, 2, 3))(frame)),
    )
    .unwrap();
    only_record(&records)
}

/// A GPU-like backend that counts frames as the real ones do. A frame wider than 32 pixels
/// stands for one the GPU cannot draw.
#[derive(Default)]
struct CountingBackend {
    gpu_frames: AtomicU64,
    cpu_fallback_frames: AtomicU64,
}

impl RasterizerBackend for CountingBackend {
    fn render_frame(&self, scene: &Scene, config: &FrameConfig) -> Result<RgbaImage, RasterError> {
        let counter = if config.width > 32 {
            &self.cpu_fallback_frames
        } else {
            &self.gpu_frames
        };
        counter.fetch_add(1, Ordering::Relaxed);
        TinySkiaBackend::headless().render_frame(scene, config)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            native_scene: true,
            browser_runtime: false,
            gpu_accelerated: true,
            supports_streaming: false,
        }
    }

    fn render_stats(&self) -> BackendRenderStats {
        BackendRenderStats {
            gpu_frames: self.gpu_frames.load(Ordering::Relaxed),
            cpu_fallback_frames: self.cpu_fallback_frames.load(Ordering::Relaxed),
            ..Default::default()
        }
    }

    fn last_cpu_fallback_reason(&self) -> Option<String> {
        (self.cpu_fallback_frames.load(Ordering::Relaxed) > 0).then(|| "too wide".into())
    }
}

#[test]
fn a_still_sends_one_completion_record_for_the_output_it_wrote() {
    let temp = unique_temp_dir("still_record");
    std::fs::create_dir_all(&temp).unwrap();
    for (format, extension) in [
        (StillImageFormat::Png, "png"),
        (StillImageFormat::Jpeg, "jpg"),
        (StillImageFormat::WebP, "webp"),
    ] {
        for (scale, size) in [(1.0, (32, 24)), (0.5, (16, 12)), (1.5, (48, 36))] {
            let record = still_record(
                &TinySkiaBackend::headless(),
                (32, 24),
                &temp.join(format!("frame.{extension}")),
                format,
                scale,
            );
            assert_eq!(record.backend, "native");
            assert_eq!(record.encoded_frames, 1);
            assert_eq!((record.output_width, record.output_height), size);
            assert_eq!(record.fps, 24.0);
            assert!(record.elapsed_ms > 0.0, "{record:?}");
            assert_eq!((record.gpu_frames, record.cpu_fallback_frames), (0, 0));
            assert_eq!(record.fallback_reason, None);
        }
    }

    let browser = still_record(
        &BrowserLikeBackend,
        (32, 24),
        &temp.join("browser.png"),
        StillImageFormat::Png,
        1.0,
    );
    assert_eq!(browser.backend, "browser");
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn a_failed_still_sends_no_completion_record() {
    let temp = unique_temp_dir("failed_still_record");
    let (control, records) = recording_control();
    // The directory does not exist, so the image cannot be written.
    render_still_fallible(
        &TinySkiaBackend::headless(),
        32,
        24,
        30.0,
        0,
        &temp.join("frame.png"),
        StillImageFormat::Png,
        &control,
        |frame| Ok::<_, std::convert::Infallible>(solid_scene(Color::rgb(1, 2, 3))(frame)),
    )
    .unwrap_err();
    assert!(records.lock().unwrap().is_empty());
}

#[test]
fn a_completion_record_counts_only_its_own_render() {
    let backend = CountingBackend::default();
    let temp = unique_temp_dir("counted_record");
    std::fs::create_dir_all(&temp).unwrap();
    let still = temp.join("frame.png");

    let fallback = still_record(&backend, (48, 24), &still, StillImageFormat::Png, 1.0);
    assert_eq!(fallback.backend, "gpu");
    assert_eq!((fallback.gpu_frames, fallback.cpu_fallback_frames), (0, 1));
    assert_eq!(fallback.fallback_reason.as_deref(), Some("too wide"));

    // The backend still remembers the earlier reason, which is not one of this render.
    let drawn = still_record(&backend, (32, 24), &still, StillImageFormat::Png, 1.0);
    assert_eq!((drawn.gpu_frames, drawn.cpu_fallback_frames), (1, 0));
    assert_eq!(drawn.fallback_reason, None);

    let (control, records) = recording_control();
    let config = PipeConfig::new(48, 24, 24.0, 3, temp.join("video.rmlc"))
        .with_codec(VideoCodec::Lossless)
        .with_control(control);
    render_to_video(&backend, &config, solid_scene(Color::rgb(1, 2, 3))).unwrap();
    let video = only_record(&records);
    assert_eq!((video.encoded_frames, video.cpu_fallback_frames), (3, 3));
    assert_eq!(video.fallback_reason.as_deref(), Some("too wide"));
    std::fs::remove_dir_all(temp).unwrap();
}

/// With a frame step the file holds every N-th frame and plays them that much slower.
#[test]
fn a_video_completion_record_gives_the_frame_rate_of_the_output() {
    let temp = unique_temp_dir("stepped_record");
    std::fs::create_dir_all(&temp).unwrap();
    let (control, records) = recording_control();
    let config = PipeConfig::new(32, 24, 24.0, 3, temp.join("video.mp4"))
        .with_frame_step(2)
        .with_encoder_backend(EncoderBackend::Native)
        .with_control(control);
    render_to_video(
        &TinySkiaBackend::headless(),
        &config,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap();
    let record = only_record(&records);
    assert_eq!((record.encoded_frames, record.fps), (3, 12.0));

    // What the file itself says.
    let demuxer =
        rust_motion_media_container::Mp4Demuxer::open_path(temp.join("video.mp4")).unwrap();
    let track = &demuxer.video_tracks()[0];
    let seconds = track.duration_ticks as f64 / f64::from(track.timescale);
    assert!(
        (f64::from(record.encoded_frames) / seconds - record.fps).abs() < 1e-9,
        "the file plays {} frames in {seconds} s",
        record.encoded_frames
    );
    std::fs::remove_dir_all(temp).unwrap();
}

#[cfg(feature = "gpu")]
#[test]
fn a_gpu_completion_record_says_why_a_frame_used_the_cpu() {
    let Ok(backend) = crate::WgpuBackend::new() else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    let temp = unique_temp_dir("gpu_record");
    std::fs::create_dir_all(&temp).unwrap();
    // Wider than any GPU texture, so the CPU draws it.
    let record = still_record(
        &backend,
        (40_000, 2),
        &temp.join("frame.png"),
        StillImageFormat::Png,
        1.0,
    );
    assert_eq!(record.backend, "gpu");
    assert_eq!((record.gpu_frames, record.cpu_fallback_frames), (0, 1));
    assert!(record.fallback_reason.is_some(), "{record:?}");
    assert_eq!(record.fallback_reason, backend.last_cpu_fallback_reason());
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn an_image_sequence_sends_one_completion_record() {
    let temp = unique_temp_dir("sequence_record");
    let config = NativeRenderConfig::new(32, 24, 24.0, 3, &temp);
    let backend = TinySkiaBackend::headless();
    for parallel in [false, true] {
        let (control, records) = recording_control();
        let progress = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&progress);
        let control = control.with_progress(move |event| {
            captured.lock().unwrap().push(event.completed_frames);
        });
        let scene = solid_scene(Color::rgb(1, 2, 3));
        let paths = if parallel {
            render_parallel_with_control(&backend, &config, &control, scene)
        } else {
            render_all_frames_with_control(&backend, &config, &control, scene)
        }
        .unwrap();

        assert_eq!(paths.len(), 3);
        assert_eq!(*progress.lock().unwrap(), vec![1, 2, 3]);
        let record = only_record(&records);
        assert_eq!(record.backend, "native");
        assert_eq!(record.encoded_frames, 3);
        assert_eq!((record.output_width, record.output_height), (32, 24));
        assert_eq!(record.fps, 24.0);
        assert!(record.elapsed_ms > 0.0, "{record:?}");
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn a_cancelled_image_sequence_sends_no_completion_record() {
    let temp = unique_temp_dir("cancelled_sequence_record");
    let config = NativeRenderConfig::new(32, 24, 24.0, 3, &temp);
    let backend = TinySkiaBackend::headless();
    let (control, records) = recording_control();
    control.cancellation_token().cancel();
    let scene = solid_scene(Color::rgb(1, 2, 3));
    assert!(matches!(
        render_all_frames_with_control(&backend, &config, &control, &scene),
        Err(RasterError::Cancelled)
    ));
    assert!(matches!(
        render_parallel_with_control(&backend, &config, &control, &scene),
        Err(RasterError::Cancelled)
    ));
    assert!(records.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(temp);
}

#[test]
fn a_video_that_cannot_be_saved_sends_no_completion_record() {
    let temp = unique_temp_dir("unsaved_record");
    // A directory with a file in it, which the finished video cannot replace.
    let output = temp.join("video.rmlc");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(output.join("keep"), b"").unwrap();
    let (control, records) = recording_control();
    let config = PipeConfig::new(32, 24, 24.0, 3, &output)
        .with_codec(VideoCodec::Lossless)
        .with_control(control);
    render_to_video(
        &TinySkiaBackend::headless(),
        &config,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(records.lock().unwrap().is_empty());
    std::fs::remove_dir_all(temp).unwrap();
}

#[cfg(all(target_os = "macos", feature = "metal"))]
#[test]
fn a_metal_completion_record_says_why_a_frame_used_the_cpu() {
    let Ok(backend) = crate::MetalComputeExecutor::new() else {
        eprintln!("skipped: no Metal device");
        return;
    };
    let temp = unique_temp_dir("metal_record");
    std::fs::create_dir_all(&temp).unwrap();
    let (control, records) = recording_control();
    // Metal has no text pipeline, so the CPU draws this frame.
    render_still_fallible(
        &backend,
        32,
        24,
        24.0,
        0,
        &temp.join("frame.png"),
        StillImageFormat::Png,
        &control,
        |_| {
            let mut scene = Scene::new();
            scene.push(SceneNode::Text {
                x: 2.0,
                y: 20.0,
                content: "a".into(),
                font_size: 16.0,
                color: Color::rgb(255, 255, 255),
                font_weight: 400,
                font_sources: Vec::new(),
            });
            Ok::<_, std::convert::Infallible>(scene)
        },
    )
    .unwrap();
    let record = only_record(&records);
    assert_eq!(record.backend, "gpu");
    assert_eq!((record.gpu_frames, record.cpu_fallback_frames), (0, 1));
    assert!(record.fallback_reason.is_some(), "{record:?}");
    std::fs::remove_dir_all(temp).unwrap();
}
