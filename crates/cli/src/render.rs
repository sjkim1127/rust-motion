//! Render execution pipeline for native CPU, GPU, and browser-backed workflows.

use std::fs;

use crate::args::{
    resolve_browser_worker_path, resolve_hybrid_backend, RenderBackend, RenderCodec, RenderRequest,
    ValidationError,
};
use crate::audio::collect_scene_audio_tracks;
use crate::composition::{
    built_in_registry, Composition, CompositionRegistry, NativeCompositionContext,
    TimeEventSchedule,
};
use crate::composition_shim::{
    uses_project_timeline, BrowserComposition, ProjectTimelineComposition,
};
use crate::gpu_retry::{cpu_retry_reason, remaining_timeout};
use crate::validate::{
    validate_composition_source, validate_render_options, validate_render_params_for_codec,
};
use rust_motion_project::Project;

#[cfg(feature = "rhai")]
use crate::rhai_runtime::RhaiComposition;

pub(crate) fn native_image_cache_bytes() -> Option<usize> {
    std::env::var("RUST_MOTION_IMAGE_CACHE_BYTES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

/// The props a render passes to its composition: the `--props` file, or an empty object.
pub(crate) fn load_props(path: Option<&std::path::Path>) -> anyhow::Result<serde_json::Value> {
    let Some(path) = path else {
        return Ok(serde_json::Value::Object(Default::default()));
    };
    let json = fs::read_to_string(path)
        .map_err(|error| anyhow::anyhow!("Failed to read props file: {error}"))?;
    serde_json::from_str(&json)
        .map_err(|error| anyhow::anyhow!("Invalid props JSON in {}: {error}", path.display()))
}

/// The `--script` composition of a request, sandboxed as a render of it is.
#[cfg(feature = "rhai")]
pub(crate) fn load_script_composition(
    request: &RenderRequest,
) -> Result<Option<RhaiComposition>, crate::composition::CompositionError> {
    let composition = request
        .script
        .as_deref()
        .map(RhaiComposition::from_file)
        .transpose()?;
    Ok(composition
        .map(|composition| composition.with_security_policy(request.effective_security_policy())))
}

/// The registry that renders the clips of a project's timeline.
pub(crate) fn project_timeline_registry(
    project: &Project,
) -> Result<CompositionRegistry, crate::composition::CompositionRegistryError> {
    let mut registry = CompositionRegistry::new();
    registry.register(ProjectTimelineComposition {
        id: project.composition.clone(),
        clips: project
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter().cloned())
            .collect(),
        registry: built_in_registry(),
    })?;
    Ok(registry)
}

/// Execute a render using the compositions shipped with the standalone CLI.
pub async fn execute_render_command(request: &RenderRequest) -> anyhow::Result<()> {
    let registry = built_in_registry();
    execute_render_command_with_registry_and_control(
        request,
        &registry,
        default_render_control(request),
    )
    .await
}

/// Execute a render using an application-provided composition registry.
pub async fn execute_render_command_with_registry(
    request: &RenderRequest,
    registry: &CompositionRegistry,
) -> anyhow::Result<()> {
    execute_render_command_with_registry_and_control(
        request,
        registry,
        default_render_control(request),
    )
    .await
}

/// Render a project timeline through the Native or GPU scene pipeline while
/// preserving the shared render request contract. Browser timelines are
/// evaluated by the browser worker.
pub async fn execute_project_render_command_with_control(
    request: &RenderRequest,
    project: &Project,
    control: rust_motion_rasterizer::RenderControl,
) -> anyhow::Result<()> {
    let time_events = TimeEventSchedule::new(project.events.clone())
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    if !uses_project_timeline(request.backend, !project.tracks.is_empty()) {
        return execute_render_command_with_registry_and_time_events_and_control(
            request,
            &built_in_registry(),
            time_events,
            control,
        )
        .await;
    }
    let registry = project_timeline_registry(project)?;
    execute_render_command_with_registry_and_time_events_and_control(
        request,
        &registry,
        time_events,
        control,
    )
    .await
}

/// Build the standard CLI progress and timeout controls for a render request.
pub fn default_render_control(request: &RenderRequest) -> rust_motion_rasterizer::RenderControl {
    // Progress is emitted by the shared render engine so every CLI render
    // path (native, browser, still, and video) has the same observable
    // behavior. Keep the CLI responsible only for request-specific timeout
    // configuration.
    let mut control = rust_motion_rasterizer::RenderControl::new()
        .with_stderr_progress()
        .with_stderr_render_stats();
    if let Some(seconds) = request.timeout_seconds {
        control = control.with_timeout(std::time::Duration::from_secs(seconds));
    }
    control
}

/// Resolve `--backend auto` to the GPU when a hardware adapter works.
///
/// Returns the backend to use, why the GPU was not used (when `auto` wanted it
/// and could not have it), and the already-initialized GPU backend so the
/// render does not pay for device and pipeline creation twice.
#[cfg(feature = "gpu")]
fn prefer_gpu(
    requested: RenderBackend,
    resolved: RenderBackend,
) -> (
    RenderBackend,
    Option<String>,
    Option<rust_motion_rasterizer::WgpuBackend>,
) {
    if requested != RenderBackend::Auto || resolved != RenderBackend::Native {
        return (resolved, None, None);
    }
    match rust_motion_rasterizer::WgpuBackend::new() {
        Ok(backend) if backend.adapter_info().is_software => {
            let info = backend.adapter_info();
            let reason = format!(
                "GPU adapter '{}' ({}) renders on the CPU; using the native backend",
                info.name, info.backend
            );
            eprintln!("rust-motion: {reason}");
            (RenderBackend::Native, Some(reason), None)
        }
        Ok(backend) => {
            let info = backend.adapter_info();
            tracing::info!(adapter = %info.name, api = %info.backend, "auto backend selected the GPU");
            (RenderBackend::Gpu, None, Some(backend))
        }
        Err(error) => {
            let reason = format!("GPU backend unavailable ({error}); using the native backend");
            eprintln!("rust-motion: {reason}");
            (RenderBackend::Native, Some(reason), None)
        }
    }
}

#[cfg(feature = "gpu")]
fn warn_about_gpu_fallback(rasterizer: &rust_motion_rasterizer::WgpuBackend) {
    let stats = rasterizer.render_stats();
    if stats.cpu_fallback_frames > 0 {
        tracing::warn!(
            gpu_frames = stats.gpu_frames,
            cpu_fallback_frames = stats.cpu_fallback_frames,
            reason = rasterizer
                .last_cpu_fallback_reason()
                .as_deref()
                .unwrap_or("unknown"),
            "GPU render used CPU fallback"
        );
    }
}

/// Execute a render with caller-owned progress, cancellation, and timeout controls.
pub async fn execute_render_command_with_control(
    request: &RenderRequest,
    control: rust_motion_rasterizer::RenderControl,
) -> anyhow::Result<()> {
    let registry = built_in_registry();
    execute_render_command_with_registry_and_control(request, &registry, control).await
}

/// Execute an application-provided composition registry with caller-owned controls.
pub async fn execute_render_command_with_registry_and_control(
    request: &RenderRequest,
    registry: &CompositionRegistry,
    control: rust_motion_rasterizer::RenderControl,
) -> anyhow::Result<()> {
    execute_render_command_with_registry_and_time_events_and_control(
        request,
        registry,
        TimeEventSchedule::default(),
        control,
    )
    .await
}

async fn execute_render_command_with_registry_and_time_events_and_control(
    request: &RenderRequest,
    registry: &CompositionRegistry,
    time_events: TimeEventSchedule,
    control: rust_motion_rasterizer::RenderControl,
) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let outcome = render_request(
        request,
        registry,
        time_events.clone(),
        control.clone(),
        None,
    )
    .await;
    let retry = outcome
        .as_ref()
        .err()
        .and_then(|error| cpu_retry_reason(request.backend, control.strict_gpu(), error));
    let Some(reason) = retry else {
        return outcome;
    };
    // The failed attempt wrote to a temporary file, so nothing is left to remove.
    eprintln!("rust-motion: {reason}");
    let control = match remaining_timeout(request.timeout_seconds, started.elapsed()) {
        Some(left) => control.with_timeout(left),
        None => control,
    };
    render_request(request, registry, time_events, control, Some(reason)).await
}

/// One attempt at a render. `gpu_failure` is why an earlier attempt on the GPU
/// failed; with it, `--backend auto` stays on the native backend.
async fn render_request(
    request: &RenderRequest,
    registry: &CompositionRegistry,
    time_events: TimeEventSchedule,
    control: rust_motion_rasterizer::RenderControl,
    gpu_failure: Option<String>,
) -> anyhow::Result<()> {
    let render_started = std::time::Instant::now();
    let warnings = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let control = {
        let warnings = std::sync::Arc::clone(&warnings);
        control.with_warnings(move |warning| {
            warnings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(warning.to_string());
        })
    };
    validate_composition_source(request.composition.as_deref(), request.script.as_ref())?;
    validate_render_params_for_codec(
        request.composition.as_deref().unwrap_or("RhaiScript"),
        request.props.as_ref(),
        request.width,
        request.height,
        request.fps,
        request.duration,
        request.codec,
    )?;
    let (frame_start, frame_end) = validate_render_options(request)?;
    let frame_count = frame_end - frame_start + 1;
    let output_frame_count = if request.codec.still_format().is_none() {
        frame_count.div_ceil(request.frame_step)
    } else {
        frame_count
    };
    for path in &request.audio {
        if !path.is_file() {
            return Err(ValidationError::AudioFileNotFound(path.clone()).into());
        }
    }

    let props = load_props(request.props.as_deref())?;
    let context = NativeCompositionContext {
        width: request.width,
        height: request.height,
        fps: request.fps,
        duration_in_frames: request.duration,
    };

    let security_policy = request.effective_security_policy();
    #[cfg(feature = "rhai")]
    let script_composition = load_script_composition(request)?;

    let effective_backend = resolve_hybrid_backend(
        request.backend,
        request.composition.as_deref(),
        request.script.as_deref(),
        registry,
    );

    // `--backend auto` prefers the GPU for compositions the native rasterizer
    // would render, and says so when it settles for the CPU instead. An explicit
    // `--backend gpu` never degrades silently: it fails if no adapter works.
    #[cfg(feature = "gpu")]
    let (effective_backend, backend_fallback_reason, mut preinit_gpu) = match gpu_failure {
        Some(reason) => (effective_backend, Some(reason), None),
        None => prefer_gpu(request.backend, effective_backend),
    };
    #[cfg(not(feature = "gpu"))]
    let backend_fallback_reason: Option<String> = gpu_failure;

    if control.strict_gpu() && effective_backend != RenderBackend::Gpu {
        let why = backend_fallback_reason
            .as_deref()
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        anyhow::bail!(
            "--strict-gpu needs the GPU backend, but this render would use the {} backend{why}. \
             Pass `--backend gpu` or `--backend auto`.",
            format!("{effective_backend:?}").to_ascii_lowercase()
        );
    }

    let browser_fallback = BrowserComposition {
        id: request
            .composition
            .clone()
            .unwrap_or_else(|| "BrowserComposition".into()),
    };

    #[cfg(feature = "rhai")]
    let composition: &dyn Composition = match script_composition.as_ref() {
        Some(composition) => composition,
        None => registry
            .get(
                request
                    .composition
                    .as_deref()
                    .expect("validated native composition ID"),
            )
            .or_else(|error| {
                if effective_backend == RenderBackend::Browser {
                    Ok(&browser_fallback as &dyn Composition)
                } else {
                    Err(error)
                }
            })?,
    };

    #[cfg(not(feature = "rhai"))]
    let composition: &dyn Composition = {
        if request.script.is_some() {
            anyhow::bail!(
                "Rhai support is not compiled in. Rebuild with `--features rhai`:\n  \
                 cargo build -p rust-motion-cli --features rhai"
            );
        }
        registry
            .get(
                request
                    .composition
                    .as_deref()
                    .expect("validated native composition ID"),
            )
            .or_else(|error| {
                if effective_backend == RenderBackend::Browser {
                    Ok(&browser_fallback as &dyn Composition)
                } else {
                    Err(error)
                }
            })?
    };

    let prepared = composition.prepare_with_time_events(&props, context, time_events.clone())?;

    // Validate the first frame before starting the encoder. Dynamic compositions
    // therefore report syntax, type, and API errors without creating an output.
    let first_scene = prepared.render(0)?;
    let mut audio_tracks = match prepared.audio_tracks()? {
        Some(tracks) => tracks,
        None if effective_backend != RenderBackend::Browser
            && request.codec.still_format().is_none()
            && request.codec != RenderCodec::Gif =>
        {
            // The output's track layout is fixed before frame rendering starts, so
            // legacy scene-derived audio must be collected across the timeline.
            // Lossless output has no audio track, so any collected track makes it
            // fail with an error instead of dropping the audio silently.
            // Implementing audio_tracks() avoids this extra render pass.
            collect_scene_audio_tracks(
                prepared.as_ref(),
                &first_scene,
                context.duration_in_frames,
                context.fps,
            )?
        }
        None => first_scene.audio_tracks(),
    };
    // A GIF has no sound, like a still, so a composition with music can still be rendered to
    // one. An explicit `--audio` has already been refused by the request validation.
    if request.codec == RenderCodec::Gif && !audio_tracks.is_empty() {
        tracing::warn!("GIF has no audio; the composition's audio tracks are left out");
        audio_tracks.clear();
    }
    audio_tracks.extend(
        request.audio.iter().map(|path| {
            rust_motion_rasterizer::AudioTrack::new(path.to_string_lossy().into_owned())
        }),
    );
    let first_scene_cache = std::sync::Arc::new(std::sync::Mutex::new(Some(first_scene)));

    tracing::info!(
        composition = composition.id(),
        backend = ?effective_backend,
        codec = ?request.codec,
        frame_start,
        frame_end,
        "Starting render"
    );

    #[cfg(feature = "gpu")]
    let mut gpu_profile_summary: Option<rust_motion_rasterizer::ProfilingSummary> = None;
    #[cfg(feature = "gpu")]
    let mut gpu_report: Option<serde_json::Value> = None;

    match effective_backend {
        RenderBackend::Native => {
            use rust_motion_rasterizer::{
                render_still_fallible_scaled, render_to_video_fallible, PipeConfig, TinySkiaBackend,
            };

            let rasterizer = TinySkiaBackend::new()
                .with_image_cache_bytes(
                    native_image_cache_bytes()
                        .unwrap_or(rust_motion_rasterizer::DEFAULT_IMAGE_CACHE_BYTES),
                )
                .with_security_policy(security_policy.clone());
            if let Some(format) = request.codec.still_format() {
                let first_scene = std::sync::Arc::clone(&first_scene_cache);
                render_still_fallible_scaled(
                    &rasterizer,
                    request.width,
                    request.height,
                    request.fps,
                    frame_start,
                    &request.output,
                    format,
                    &control,
                    request.scale,
                    |frame| {
                        if frame == 0 {
                            let mut cached = first_scene
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(scene) = cached.take() {
                                return Ok(scene);
                            }
                        }
                        prepared.render(frame)
                    },
                )?;
            } else {
                let first_scene = std::sync::Arc::clone(&first_scene_cache);
                let pipe_config = PipeConfig::new(
                    request.width,
                    request.height,
                    request.fps,
                    output_frame_count,
                    &request.output,
                )
                .with_scale(request.scale)
                .with_concurrency(
                    request.effective_concurrency(
                        std::thread::available_parallelism()
                            .map(|n| n.get())
                            .unwrap_or(4),
                    ),
                )
                .with_frame_start(frame_start)
                .with_frame_step(request.frame_step)
                .with_codec(request.codec.video_codec().expect("video codec validated"))
                .with_hw_accel(request.hw_accel)
                .with_encoder_backend(request.encoder)
                .with_quality(request.crf, &request.preset)
                .with_audio_tracks(audio_tracks.clone())
                .with_control(control.clone())
                .with_security_policy(security_policy.clone());
                render_to_video_fallible(&rasterizer, &pipe_config, move |frame| {
                    if frame == 0 {
                        let mut cached = first_scene
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(scene) = cached.take() {
                            return Ok(scene);
                        }
                    }
                    prepared.render(frame)
                })?;
            }
        }
        RenderBackend::Browser => {
            use rust_motion_rasterizer::{
                render_still_fallible_scaled, render_web_to_video_fallible, BrowserFrameBackend,
                PipeConfig,
            };
            let worker = resolve_browser_worker_path()?;

            let url = std::env::var("RUST_MOTION_BROWSER_URL")
                .unwrap_or_else(|_| "http://localhost:1420".to_string());
            let browser_capacity = std::env::var("RUST_MOTION_BROWSER_CONCURRENCY")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|parallelism| parallelism.get().min(4))
                        .unwrap_or(1)
                });
            let concurrency = request.effective_concurrency(browser_capacity);
            let node =
                std::env::var_os("RUST_MOTION_BROWSER_NODE").unwrap_or_else(|| "node".into());
            let mut rasterizer =
                BrowserFrameBackend::with_concurrency(node, worker, url, concurrency)
                    .map_err(|error| anyhow::anyhow!("Browser backend init failed: {error}"))?
                    .with_frame_cache_bytes(
                        std::env::var("RUST_MOTION_FRAME_CACHE_BYTES")
                            .ok()
                            .and_then(|value| value.parse::<usize>().ok())
                            .filter(|value| *value > 0)
                            .unwrap_or(rust_motion_rasterizer::DEFAULT_MAX_CACHE_BYTES),
                    );
            if !std::env::var("RUST_MOTION_BROWSER_TRANSPORT")
                .ok()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("base64"))
            {
                rasterizer = rasterizer.with_file_transport(true);
            }
            rasterizer.set_composition(
                request
                    .composition
                    .as_deref()
                    .unwrap_or("BrowserComposition"),
            )?;
            rasterizer.set_props(props.clone())?;
            rasterizer.set_time_events(
                time_events
                    .to_events()
                    .into_iter()
                    .map(|event| rust_motion_rasterizer::WebTimeEvent {
                        id: event.id,
                        frame: event.frame,
                    })
                    .collect(),
            )?;
            if let Some(format) = request.codec.still_format() {
                render_still_fallible_scaled(
                    &rasterizer,
                    request.width,
                    request.height,
                    request.fps,
                    frame_start,
                    &request.output,
                    format,
                    &control,
                    request.scale,
                    // BrowserFrameBackend owns the browser request; the Scene
                    // value is intentionally empty for this backend.
                    |_| Ok::<_, std::convert::Infallible>(rust_motion_rasterizer::Scene::new()),
                )?;
            } else {
                let pipe_config = PipeConfig::new(
                    request.width,
                    request.height,
                    request.fps,
                    output_frame_count,
                    &request.output,
                )
                .with_scale(request.scale)
                .with_concurrency(request.effective_concurrency(rasterizer.worker_count()))
                .with_frame_start(frame_start)
                .with_frame_step(request.frame_step)
                .with_codec(request.codec.video_codec().expect("video codec validated"))
                .with_hw_accel(request.hw_accel)
                .with_encoder_backend(request.encoder)
                .with_quality(request.crf, &request.preset)
                .with_audio_tracks(audio_tracks.clone())
                .with_control(control.clone())
                .with_security_policy(security_policy.clone());
                render_web_to_video_fallible(&rasterizer, &pipe_config, props.clone())?;
            }
        }
        RenderBackend::Gpu => {
            #[cfg(not(feature = "gpu"))]
            anyhow::bail!(
                "GPU backend is not compiled in. Rebuild with `--features gpu`:\n  \
                 cargo build -p rust-motion-cli --features gpu"
            );

            #[cfg(feature = "gpu")]
            {
                use rust_motion_rasterizer::{
                    render_still_fallible_scaled, render_to_video_fallible, PipeConfig, WgpuBackend,
                };

                #[cfg_attr(not(all(target_os = "macos", feature = "metal")), allow(unused_mut))]
                let mut handled_by_metal = false;
                #[cfg(all(target_os = "macos", feature = "metal"))]
                if request.codec.still_format().is_none() && !control.strict_gpu() {
                    let video_codec = request.codec.video_codec().expect("video codec validated");
                    let first_scene_metal_native = first_scene_cache
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .as_ref()
                        .is_some_and(
                            rust_motion_rasterizer::MetalComputeExecutor::supports_native_scene,
                        );
                    let use_metal_zero_copy = first_scene_metal_native
                        && request.hw_accel == rust_motion_rasterizer::HwAccel::VideoToolbox
                        && matches!(
                            video_codec,
                            rust_motion_rasterizer::VideoCodec::H264
                                | rust_motion_rasterizer::VideoCodec::H265
                        )
                        && matches!(
                            request.encoder,
                            rust_motion_rasterizer::EncoderBackend::Auto
                                | rust_motion_rasterizer::EncoderBackend::Native
                        );
                    if use_metal_zero_copy {
                        use rust_motion_rasterizer::{
                            EncoderBackend, MetalComputeExecutor, RasterizerBackend,
                        };
                        let metal = MetalComputeExecutor::new()
                            .map_err(|error| {
                                anyhow::anyhow!("Metal zero-copy backend init failed: {error}")
                            })?
                            .with_image_cache_bytes(
                                native_image_cache_bytes()
                                    .unwrap_or(rust_motion_rasterizer::DEFAULT_IMAGE_CACHE_BYTES),
                            )
                            .with_security_policy(security_policy.clone());

                        let first_scene = std::sync::Arc::clone(&first_scene_cache);
                        let pipe_config = PipeConfig::new(
                            request.width,
                            request.height,
                            request.fps,
                            output_frame_count,
                            &request.output,
                        )
                        .with_scale(request.scale)
                        .with_concurrency(
                            request.effective_concurrency(
                                std::thread::available_parallelism()
                                    .map(|n| n.get())
                                    .unwrap_or(4),
                            ),
                        )
                        .with_frame_start(frame_start)
                        .with_frame_step(request.frame_step)
                        .with_codec(video_codec)
                        .with_hw_accel(request.hw_accel)
                        .with_encoder_backend(EncoderBackend::Native)
                        .with_quality(request.crf, &request.preset)
                        .with_audio_tracks(audio_tracks.clone())
                        .with_control(control.clone())
                        .with_security_policy(security_policy.clone());

                        render_to_video_fallible(&metal, &pipe_config, |frame| {
                            if frame == 0 {
                                let mut cached = first_scene
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(scene) = cached.take() {
                                    return Ok(scene);
                                }
                            }
                            prepared.render(frame)
                        })?;
                        let mstats = metal.render_stats();
                        gpu_report = Some(serde_json::json!({
                            "adapter": {
                                "name": metal.device_name(),
                                "backend": "metal",
                                "device_type": "integrated",
                                "driver": "",
                                "is_software": false,
                            },
                            "strict": false,
                            "gpu_frames": mstats.gpu_frames,
                            "cpu_fallback_frames": mstats.cpu_fallback_frames,
                            "zero_copy_frames": metal.zero_copy_frames(),
                            "native_raster2d_passes": metal.native_raster2d_passes(),
                            "cpu_raster2d_passes": metal.cpu_raster2d_passes(),
                        }));
                        handled_by_metal = true;
                    }
                }

                if !handled_by_metal {
                    let profile_enabled = std::env::var("RUST_MOTION_PROFILE")
                        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);

                    let rasterizer = match preinit_gpu.take() {
                        Some(backend) => backend,
                        None => WgpuBackend::new().map_err(|error| {
                            anyhow::anyhow!(
                                "GPU backend init failed: {error}\n  \
                             Use `--backend auto` to fall back to the CPU backend, or \
                             `--backend native`."
                            )
                        })?,
                    }
                    .with_image_cache_bytes(
                        native_image_cache_bytes()
                            .unwrap_or(rust_motion_rasterizer::DEFAULT_IMAGE_CACHE_BYTES),
                    )
                    .with_security_policy(security_policy.clone())
                    .with_profiling(profile_enabled)
                    .with_strict_gpu(control.strict_gpu());
                    if control.strict_gpu() && rasterizer.adapter_info().is_software {
                        let info = rasterizer.adapter_info();
                        anyhow::bail!(
                        "--strict-gpu needs a hardware GPU, but adapter '{}' ({}) renders on the CPU",
                        info.name,
                        info.backend
                    );
                    }
                    if let Some(format) = request.codec.still_format() {
                        let first_scene = std::sync::Arc::clone(&first_scene_cache);
                        render_still_fallible_scaled(
                            &rasterizer,
                            request.width,
                            request.height,
                            request.fps,
                            frame_start,
                            &request.output,
                            format,
                            &control,
                            request.scale,
                            |frame| {
                                if frame == 0 {
                                    let mut cached = first_scene
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    if let Some(scene) = cached.take() {
                                        return Ok(scene);
                                    }
                                }
                                prepared.render(frame)
                            },
                        )?;
                        warn_about_gpu_fallback(&rasterizer);
                    } else {
                        let first_scene = std::sync::Arc::clone(&first_scene_cache);
                        let pipe_config = PipeConfig::new(
                            request.width,
                            request.height,
                            request.fps,
                            output_frame_count,
                            &request.output,
                        )
                        .with_scale(request.scale)
                        .with_concurrency(
                            request.effective_concurrency(
                                std::thread::available_parallelism()
                                    .map(|n| n.get())
                                    .unwrap_or(4),
                            ),
                        )
                        .with_frame_start(frame_start)
                        .with_frame_step(request.frame_step)
                        .with_codec(request.codec.video_codec().expect("video codec validated"))
                        .with_hw_accel(request.hw_accel)
                        .with_encoder_backend(request.encoder)
                        .with_quality(request.crf, &request.preset)
                        .with_audio_tracks(audio_tracks.clone())
                        .with_control(control.clone())
                        .with_security_policy(security_policy.clone());
                        render_to_video_fallible(&rasterizer, &pipe_config, move |frame| {
                            if frame == 0 {
                                let mut cached = first_scene
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(scene) = cached.take() {
                                    return Ok(scene);
                                }
                            }
                            prepared.render(frame)
                        })?;
                    }
                    if profile_enabled {
                        let summary = rasterizer.profile_summary();
                        eprintln!("\n{}", summary.render_table());
                        gpu_profile_summary = Some(summary);
                    }
                    let stats = rasterizer.render_stats();
                    gpu_report = Some(serde_json::json!({
                        "adapter": rasterizer.adapter_info(),
                        "strict": rasterizer.is_strict_gpu(),
                        "gpu_frames": stats.gpu_frames,
                        "cpu_fallback_frames": stats.cpu_fallback_frames,
                        "fallback": rasterizer.fallback_breakdown(),
                        "last_fallback_reason": rasterizer.last_cpu_fallback_reason(),
                        "cpu_island_frames": rasterizer.cpu_island_frames(),
                        "cpu_island_pixels": rasterizer.cpu_island_pixels(),
                    }));
                }
            }
        }
        RenderBackend::Metal => {
            #[cfg(not(all(target_os = "macos", feature = "metal")))]
            anyhow::bail!(
                "Metal backend is only available on macOS when compiled with `--features metal`:\n  \
                 cargo build -p rust-motion-cli --features metal"
            );

            #[cfg(all(target_os = "macos", feature = "metal"))]
            {
                use rust_motion_rasterizer::{
                    render_still_fallible_scaled, render_to_video_fallible, EncoderBackend,
                    HwAccel, MetalComputeExecutor, PipeConfig, VideoCodec,
                };

                let rasterizer = MetalComputeExecutor::new()
                    .map_err(|error| anyhow::anyhow!("Metal backend init failed: {error}"))?
                    .with_image_cache_bytes(
                        native_image_cache_bytes()
                            .unwrap_or(rust_motion_rasterizer::DEFAULT_IMAGE_CACHE_BYTES),
                    )
                    .with_security_policy(security_policy.clone());

                if let Some(format) = request.codec.still_format() {
                    let first_scene = std::sync::Arc::clone(&first_scene_cache);
                    render_still_fallible_scaled(
                        &rasterizer,
                        request.width,
                        request.height,
                        request.fps,
                        frame_start,
                        &request.output,
                        format,
                        &control,
                        request.scale,
                        |frame| {
                            if frame == 0 {
                                let mut cached = first_scene
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(scene) = cached.take() {
                                    return Ok(scene);
                                }
                            }
                            prepared.render(frame)
                        },
                    )?;
                } else {
                    let video_codec = request.codec.video_codec().expect("video codec validated");
                    let effective_hw_accel = if request.hw_accel == HwAccel::Auto
                        && matches!(video_codec, VideoCodec::H264 | VideoCodec::H265)
                    {
                        HwAccel::VideoToolbox
                    } else {
                        request.hw_accel
                    };
                    let effective_encoder = if request.encoder == EncoderBackend::Auto
                        && matches!(video_codec, VideoCodec::H264 | VideoCodec::H265)
                    {
                        EncoderBackend::Native
                    } else {
                        request.encoder
                    };

                    let first_scene = std::sync::Arc::clone(&first_scene_cache);
                    let pipe_config = PipeConfig::new(
                        request.width,
                        request.height,
                        request.fps,
                        output_frame_count,
                        &request.output,
                    )
                    .with_scale(request.scale)
                    .with_concurrency(
                        request.effective_concurrency(
                            std::thread::available_parallelism()
                                .map(|n| n.get())
                                .unwrap_or(4),
                        ),
                    )
                    .with_frame_start(frame_start)
                    .with_frame_step(request.frame_step)
                    .with_codec(video_codec)
                    .with_hw_accel(effective_hw_accel)
                    .with_encoder_backend(effective_encoder)
                    .with_quality(request.crf, &request.preset)
                    .with_audio_tracks(audio_tracks.clone())
                    .with_control(control.clone())
                    .with_security_policy(security_policy.clone());

                    render_to_video_fallible(&rasterizer, &pipe_config, move |frame| {
                        if frame == 0 {
                            let mut cached = first_scene
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(scene) = cached.take() {
                                return Ok(scene);
                            }
                        }
                        prepared.render(frame)
                    })?;
                }
            }
        }
        RenderBackend::Auto => {
            unreachable!("effective_backend is always resolved before rendering")
        }
    }

    tracing::info!(output = %request.output.display(), "Render completed");
    if std::env::var_os("RUST_MOTION_JSON").is_some() {
        #[allow(unused_mut)]
        let mut json_obj = serde_json::json!({
            "ok": true,
            "output": request.output,
            "backend": format!("{:?}", request.backend).to_ascii_lowercase(),
            "codec": format!("{:?}", request.codec).to_ascii_lowercase(),
            "frame_start": frame_start,
            "frame_end": frame_end,
            "frames": output_frame_count,
            "elapsed_ms": render_started.elapsed().as_secs_f64() * 1000.0,
            "effective_backend": format!("{effective_backend:?}").to_ascii_lowercase(),
            "backend_fallback_reason": backend_fallback_reason,
            "strict_gpu": control.strict_gpu(),
            "warnings": *warnings.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        });
        #[cfg(feature = "gpu")]
        if let (Some(gpu), Some(map)) = (gpu_report, json_obj.as_object_mut()) {
            map.insert("gpu".to_string(), gpu);
        }
        #[cfg(feature = "gpu")]
        if let Some(ref prof) = gpu_profile_summary {
            if let Some(map) = json_obj.as_object_mut() {
                map.insert(
                    "profile".to_string(),
                    serde_json::to_value(prof).unwrap_or_default(),
                );
            }
        }
        println!("{}", json_obj);
    }
    Ok(())
}

#[cfg(all(test, feature = "gpu"))]
mod gpu_selection_tests {
    use super::*;

    #[test]
    fn only_auto_resolved_to_native_considers_the_gpu() {
        // These must not touch the GPU at all, so they pass on machines
        // without an adapter.
        for (requested, resolved) in [
            (RenderBackend::Native, RenderBackend::Native),
            (RenderBackend::Gpu, RenderBackend::Gpu),
            (RenderBackend::Browser, RenderBackend::Browser),
            (RenderBackend::Auto, RenderBackend::Browser),
        ] {
            let (backend, reason, gpu) = prefer_gpu(requested, resolved);
            assert_eq!(backend, resolved);
            assert!(reason.is_none());
            assert!(gpu.is_none());
        }
    }

    #[test]
    fn auto_either_gets_a_working_gpu_or_says_why_not() {
        let (backend, reason, gpu) = prefer_gpu(RenderBackend::Auto, RenderBackend::Native);
        match backend {
            RenderBackend::Gpu => {
                assert!(gpu.is_some());
                assert!(reason.is_none());
            }
            RenderBackend::Native => {
                assert!(gpu.is_none());
                assert!(
                    reason.is_some(),
                    "auto settled for the CPU without saying why"
                );
            }
            other => panic!("auto resolved to unexpected backend {other:?}"),
        }
    }
}
