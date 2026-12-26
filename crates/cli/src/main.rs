use clap::{Args as _, CommandFactory as _, FromArgMatches as _};
use rust_motion_cli::{
    default_render_control, execute_render_command_with_control, run_doctor, run_inspect_backends,
    run_inspect_codecs, run_inspect_compositions, run_validate_with_options, serve::ServeConfig,
    Cli, Commands, RenderRequest, ValidateOptions, EXIT_MISSING_DEPENDENCY,
    EXIT_TIMEOUT_OR_CANCELLED, EXIT_VALIDATION_ERROR,
};
use std::time::Instant;

fn project_codec(output: &std::path::Path) -> anyhow::Result<rust_motion_cli::RenderCodec> {
    match output.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => Ok(rust_motion_cli::RenderCodec::Png),
        "jpg" | "jpeg" => Ok(rust_motion_cli::RenderCodec::Jpeg),
        "webp" => Ok(rust_motion_cli::RenderCodec::Webp),
        "mp4" => Ok(rust_motion_cli::RenderCodec::H264),
        "webm" => Ok(rust_motion_cli::RenderCodec::Vp9),
        "mov" => Ok(rust_motion_cli::RenderCodec::ProRes),
        "gif" => Ok(rust_motion_cli::RenderCodec::Gif),
        "rmlc" => Ok(rust_motion_cli::RenderCodec::Lossless),
        _ => anyhow::bail!("Cannot infer project codec from output extension; use .mp4, .webm, .mov, .gif, .rmlc, .png, .jpg, or .webp"),
    }
}

// The inputs `validate` evaluates a script or composition with (size, frame rate, length and
// sandbox), taken and defaulted as `render` takes them.
#[derive(Debug, clap::Args)]
struct ValidateArgs {
    /// Render width.
    #[arg(long, default_value_t = ValidateOptions::default().width, conflicts_with = "project")]
    width: u32,

    /// Render height.
    #[arg(long, default_value_t = ValidateOptions::default().height, conflicts_with = "project")]
    height: u32,

    /// Frames per second.
    #[arg(long, default_value_t = ValidateOptions::default().fps, conflicts_with = "project")]
    fps: f64,

    /// Duration in frames.
    #[arg(long, default_value_t = ValidateOptions::default().duration, conflicts_with = "project")]
    duration: u32,

    /// Allowed root directory for media assets. May be repeated (alias: --media-root).
    #[arg(
        long = "sandbox-root",
        alias = "media-root",
        value_name = "DIR",
        conflicts_with = "project"
    )]
    sandbox_roots: Vec<std::path::PathBuf>,

    /// Run in permissive mode without sandbox jail (unrestricted filesystem access).
    #[arg(long, default_value_t = false, conflicts_with = "project")]
    permissive: bool,
}

/// Parses the command line. The options of `validate` are added here because
/// `Commands::Validate` cannot gain fields without breaking the callers that build it.
fn parse_cli() -> (Cli, ValidateOptions) {
    let matches = Cli::command()
        .mut_subcommand("validate", ValidateArgs::augment_args)
        .get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let mut options = ValidateOptions::default();
    if let Some(matches) = matches.subcommand_matches("validate") {
        let args = ValidateArgs::from_arg_matches(matches).unwrap_or_else(|error| error.exit());
        options.width = args.width;
        options.height = args.height;
        options.fps = args.fps;
        options.duration = args.duration;
        options.sandbox_roots = args.sandbox_roots;
        options.permissive = args.permissive;
    }
    (cli, options)
}

fn main() -> anyhow::Result<()> {
    // Box the async dispatch future so it lives on the heap instead of the main
    // thread stack (1 MB default on Windows debug builds).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(Box::pin(async_main()))
}

async fn async_main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("info,rust_motion_renderer=debug,rust_motion_rasterizer=debug")
        .init();

    let (mut cli, validate_options) = parse_cli();
    if std::env::var("RUST_MOTION_JSON")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        cli.json = true;
    }
    if cli.json {
        std::env::set_var("RUST_MOTION_JSON", "1");
    }

    match &cli.command {
        Commands::Render {
            composition,
            script,
            props,
            output,
            audio,
            width,
            height,
            scale,
            fps,
            duration,
            backend,
            codec,
            frame_start,
            frame_end,
            frame_step,
            concurrency,
            timeout_seconds,
            crf,
            preset,
            hw_accel,
            encoder,
            sandbox_roots,
            permissive,
            profile,
            strict_gpu,
        } => {
            if *profile {
                std::env::set_var("RUST_MOTION_PROFILE", "1");
            }
            let request = RenderRequest {
                composition: composition.clone(),
                script: script.clone(),
                props: props.clone(),
                output: output.clone(),
                audio: audio.clone(),
                width: *width,
                height: *height,
                scale: *scale,
                fps: *fps,
                duration: *duration,
                backend: *backend,
                codec: *codec,
                frame_start: *frame_start,
                frame_end: *frame_end,
                frame_step: *frame_step,
                concurrency: *concurrency,
                timeout_seconds: *timeout_seconds,
                crf: *crf,
                preset: preset.clone(),
                hw_accel: (*hw_accel).into(),
                encoder: (*encoder).into(),
                sandbox_roots: sandbox_roots.clone(),
                permissive: *permissive,
            };
            let control = default_render_control(&request).with_strict_gpu(*strict_gpu);
            let cancellation = control.cancellation_token();
            let signal_task = tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    tracing::warn!("Cancellation requested; stopping render");
                    cancellation.cancel();
                }
            });
            let result = execute_render_command_with_control(&request, control).await;
            signal_task.abort();
            if let Err(error) = result {
                if std::env::var_os("RUST_MOTION_JSON").is_some() {
                    println!(
                        "{}",
                        serde_json::json!({
                            "ok": false,
                            "error": error.to_string(),
                            "output": request.output,
                            "backend": format!("{:?}", request.backend).to_ascii_lowercase(),
                            "codec": format!("{:?}", request.codec).to_ascii_lowercase(),
                        })
                    );
                }
                let err_str = error.to_string();
                if err_str.contains(rust_motion_rasterizer::NOT_BUILT_IN) {
                    eprintln!("Error: {error}");
                    std::process::exit(EXIT_MISSING_DEPENDENCY);
                } else if err_str.contains("timed out")
                    || err_str.contains("timeout")
                    || err_str.contains("cancelled")
                {
                    eprintln!("Error: {error}");
                    std::process::exit(EXIT_TIMEOUT_OR_CANCELLED);
                }
                return Err(error);
            }
        }
        Commands::Vector { command } => {
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            if let Err(failure) = rust_motion_cli::vector::run(command, json_mode) {
                failure.emit(json_mode);
                std::process::exit(failure.exit_code);
            }
        }
        Commands::Font { command } => {
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            match rust_motion_cli::font::run(command) {
                Ok(output) if json_mode => {
                    println!("{}", serde_json::to_string_pretty(&output.json)?);
                }
                Ok(output) => println!("{}", output.human),
                Err(error) if json_mode => {
                    let error = format!("{error:#}");
                    println!("{}", serde_json::json!({"ok": false, "error": error}));
                    std::process::exit(rust_motion_cli::EXIT_GENERAL_ERROR);
                }
                Err(error) => return Err(error),
            }
        }
        Commands::Scene3d { command } => {
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            match rust_motion_cli::scene3d::run(command) {
                Ok(output) if json_mode => {
                    println!("{}", serde_json::to_string_pretty(&output.json)?);
                }
                Ok(output) => println!("{}", output.human),
                Err(failure) => {
                    if json_mode {
                        let report = serde_json::json!({"ok": false, "error": failure.message});
                        println!("{report}");
                    } else {
                        eprintln!("Error: {}", failure.message);
                    }
                    std::process::exit(failure.exit_code);
                }
            }
        }
        Commands::Skill { command } => {
            use rust_motion_cli::skill;
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            match skill::run(command) {
                Ok(None) if json_mode => println!("{}", serde_json::json!({"skill": skill::SKILL})),
                Ok(None) => print!("{}", skill::SKILL),
                Ok(Some(installed)) if json_mode => println!(
                    "{}",
                    serde_json::json!({
                        "ok": true,
                        "path": installed.path,
                        "changed": installed.changed,
                    })
                ),
                Ok(Some(installed)) if installed.changed => {
                    println!("Installed the skill in {}", installed.path.display());
                }
                Ok(Some(installed)) => {
                    println!("{} is already up to date", installed.path.display());
                }
                Err(error) if json_mode => {
                    let error = format!("{error:#}");
                    println!("{}", serde_json::json!({"ok": false, "error": error}));
                    std::process::exit(rust_motion_cli::EXIT_GENERAL_ERROR);
                }
                Err(error) => return Err(error),
            }
        }
        Commands::Remotion { node, command } => {
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            match rust_motion_cli::remotion::execute_remotion(node, command) {
                Ok(output) => {
                    if json_mode {
                        println!("{}", serde_json::to_string_pretty(&output.json)?);
                    } else {
                        println!("{}", output.human);
                    }
                }
                Err(error) => {
                    if json_mode {
                        println!(
                            "{}",
                            serde_json::to_string(&serde_json::json!({
                                "ok": false,
                                "error": error.to_string(),
                            }))?
                        );
                    }
                    eprintln!("Error: {error}");
                    std::process::exit(error.exit_code());
                }
            }
        }
        Commands::Migrate {
            input,
            target,
            output,
            experimental: _,
        } => {
            eprintln!("[EXPERIMENTAL] rust-motion migrate generates a starting scaffold template.");
            eprintln!(
                "    Complex TypeScript logic and full CSS layouts require manual adaptation.\n"
            );

            let target_mode: rust_motion_cli::MigrationTarget =
                target.parse().map_err(|e: String| anyhow::anyhow!("{e}"))?;
            let source = std::fs::read_to_string(input)
                .map_err(|e| anyhow::anyhow!("Failed to read '{input:?}': {e}"))?;

            let (code, stats) = rust_motion_cli::transpile_remotion(&source, target_mode)
                .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;

            if let Some(out_path) = output {
                std::fs::write(out_path, &code)
                    .map_err(|e| anyhow::anyhow!("Failed to write to '{out_path:?}': {e}"))?;
                println!("Successfully migrated {input:?} -> {out_path:?}");
            } else {
                println!("{code}");
            }

            eprintln!(
                "Migration summary: {} hooks, {} interpolations, {} springs, {} sequences, {} loops converted",
                stats.hooks_converted,
                stats.interpolations_converted,
                stats.springs_converted,
                stats.sequences_converted,
                stats.loops_converted
            );
        }
        Commands::ListCompositions => {
            let compositions = rust_motion_cli::built_in_registry()
                .ids()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if std::env::var_os("RUST_MOTION_JSON").is_some() {
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "compositions": compositions})
                );
            } else {
                for composition in compositions {
                    println!("{composition}");
                }
            }
        }
        Commands::WebcodecsDrift {
            worker,
            node,
            url,
            composition,
            width,
            height,
            fps,
            frame_start,
            frames,
            concurrency,
            repetitions,
            output,
            csv,
        } => {
            if *frames == 0 {
                anyhow::bail!("--frames must be greater than zero");
            }
            if *concurrency == 0 {
                anyhow::bail!("--concurrency must be greater than zero");
            }
            if *repetitions == 0 {
                anyhow::bail!("--repetitions must be greater than zero");
            }
            if !fps.is_finite() || *fps <= 0.0 {
                anyhow::bail!("--fps must be finite and greater than zero");
            }
            let backend = rust_motion_rasterizer::BrowserFrameBackend::with_concurrency(
                node,
                worker,
                url.clone(),
                *concurrency,
            )?;
            backend.set_composition(composition.clone())?;
            let frame_numbers = (0..*frames)
                .map(|offset| {
                    frame_start
                        .checked_add(offset)
                        .ok_or_else(|| anyhow::anyhow!("frame range overflows u32"))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let render_sequence = || -> anyhow::Result<(
                rust_motion_rasterizer::WebFrameDriftReport,
                std::time::Duration,
            )> {
                let started = Instant::now();
                let mut samples = Vec::with_capacity(*frames as usize);
                for batch in frame_numbers.chunks(*concurrency) {
                    let backend_ref = &backend;
                    let batch_results = std::thread::scope(|scope| {
                        let handles = batch.iter().map(|&frame| {
                            let backend = backend_ref;
                            scope.spawn(move || {
                                let request = rust_motion_rasterizer::WebFrameRequest {
                                    composition: Some(composition.clone()),
                                    frame,
                                    fps: *fps,
                                    width: *width,
                                    height: *height,
                                    props: serde_json::json!({}),
                                    assets: Vec::new(),
                                    timeline: Vec::new(),
                                    time_events: Vec::new(),
                                    image_format: None,
                                    jpeg_quality: None,
                                    transparent: true,
                                    transport: Some("rgba".into()),
                                };
                                let (_, timing) = backend
                                    .render_web_frame_with_timing(&request)
                                    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
                                let timing = timing.ok_or_else(|| {
                                    anyhow::anyhow!(
                                        "frame {frame} did not return WebCodecs timing metadata"
                                    )
                                })?;
                                Ok::<_, anyhow::Error>((frame, timing))
                            })
                        });
                        handles
                            .map(|handle| {
                                handle.join().map_err(|_| {
                                    anyhow::anyhow!("WebCodecs frame worker panicked")
                                })?
                            })
                            .collect::<anyhow::Result<Vec<_>>>()
                    })?;
                    samples.extend(batch_results);
                }
                samples.sort_by_key(|(frame, _)| *frame);
                let report = rust_motion_rasterizer::WebFrameDriftReport::from_samples(&samples)
                    .ok_or_else(|| anyhow::anyhow!("no WebCodecs timing samples were collected"))?;
                Ok((report, started.elapsed()))
            };
            let mut runs = Vec::with_capacity(*repetitions);
            for _ in 0..*repetitions {
                // Repetitions are intended to measure the same uncached
                // workload, not cache-hit latency from the previous run.
                backend.clear_frame_cache();
                runs.push(render_sequence()?);
            }
            let report = runs[0].0;
            let mut elapsed_ms = runs
                .iter()
                .map(|(_, duration)| duration.as_secs_f64() * 1000.0)
                .collect::<Vec<_>>();
            elapsed_ms.sort_by(f64::total_cmp);
            let percentile = |rank: usize| {
                let nearest_rank = (elapsed_ms.len() * rank).div_ceil(100).max(1);
                elapsed_ms[nearest_rank - 1]
            };
            let artifact = serde_json::json!({
                "drift": report,
                "repetitions": elapsed_ms.len(),
                "elapsed_ms": elapsed_ms,
                "p50_ms": percentile(50),
                "p95_ms": percentile(95),
            });
            std::fs::write(output, serde_json::to_string_pretty(&artifact)?)?;
            if let Some(csv_path) = csv {
                let mut csv_output = String::from(
                    "repetition,elapsed_ms,sample_count,mean_abs_drift_frames,max_abs_drift_frames,non_contiguous_samples\n",
                );
                for (index, elapsed) in elapsed_ms.iter().enumerate() {
                    csv_output.push_str(&format!(
                        "{},{:.3},{}\n",
                        index + 1,
                        elapsed,
                        report.to_csv_row()
                    ));
                }
                std::fs::write(csv_path, csv_output)?;
            }
            println!(
                "validated {} WebCodecs frames across {} repetitions (p50 {:.2}ms, p95 {:.2}ms)",
                report.sample_count,
                elapsed_ms.len(),
                percentile(50),
                percentile(95)
            );
        }
        Commands::ValidateProject { input } => {
            let project = rust_motion_project::Project::load(input)
                .map_err(|error| anyhow::anyhow!("Project validation failed: {error}"))?;
            if let Some(parent) = input.parent() {
                project.validate_asset_files(parent)?;
            }
            println!("{}", serde_json::to_string_pretty(&project)?);
        }
        Commands::RenderProject {
            input,
            output,
            asset_cache_dir,
            max_total_asset_bytes,
            sandbox_roots,
            permissive,
        } => {
            let mut project = rust_motion_project::Project::load(input)
                .map_err(|error| anyhow::anyhow!("Project validation failed: {error}"))?;
            let project_dir = input
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(std::path::Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            project.validate_asset_files(&project_dir)?;
            project.resolve_local_asset_paths(&project_dir);
            if let Some(cache_dir) = asset_cache_dir {
                project.materialize_remote_assets(
                    cache_dir,
                    256 * 1024 * 1024,
                    *max_total_asset_bytes,
                )?;
            }
            let effective_sandbox_roots = rust_motion_cli::args::project_sandbox_roots(
                &project_dir,
                asset_cache_dir.as_deref(),
                sandbox_roots,
                *permissive,
            );
            let props_path = unique_temp_props_path();
            std::fs::write(&props_path, serde_json::to_vec(&project.props)?)?;
            let _props_guard = TempFileGuard(props_path.clone());
            let request = RenderRequest {
                composition: Some(project.composition.clone()),
                script: None,
                props: Some(props_path.clone()),
                output: output.clone(),
                audio: rust_motion_cli::project_audio_assets_from_dir(&project, &project_dir),
                width: project.settings.width,
                height: project.settings.height,
                scale: project.settings.scale,
                fps: project.settings.fps,
                duration: project.settings.duration,
                backend: match project.settings.backend {
                    rust_motion_project::BackendKind::Native => {
                        rust_motion_cli::RenderBackend::Native
                    }
                    rust_motion_project::BackendKind::Browser => {
                        rust_motion_cli::RenderBackend::Browser
                    }
                    rust_motion_project::BackendKind::Gpu => rust_motion_cli::RenderBackend::Gpu,
                    rust_motion_project::BackendKind::Auto => rust_motion_cli::RenderBackend::Auto,
                },

                codec: project_codec(output)?,
                frame_start: project.settings.frame_start.unwrap_or(0),
                frame_end: project.settings.frame_end,
                frame_step: project.settings.frame_step,
                concurrency: project.settings.concurrency.map(|value| value as usize),
                timeout_seconds: None,
                crf: project.settings.crf.unwrap_or(18),
                preset: project
                    .settings
                    .preset
                    .clone()
                    .unwrap_or_else(|| "fast".into()),
                hw_accel: rust_motion_rasterizer::HwAccel::Auto,
                encoder: rust_motion_rasterizer::EncoderBackend::Auto,
                sandbox_roots: effective_sandbox_roots,
                permissive: *permissive,
            };
            let _browser_env_guard = BrowserEnvGuard::capture(&[
                "RUST_MOTION_BROWSER_ASSETS",
                "RUST_MOTION_BROWSER_TIMELINE",
                "RUST_MOTION_BROWSER_IMAGE_FORMAT",
                "RUST_MOTION_BROWSER_JPEG_QUALITY",
                "RUST_MOTION_BROWSER_FRAME_TIMEOUT_MS",
                "RUST_MOTION_BROWSER_TRANSPORT",
                "RUST_MOTION_BROWSER_TRANSPORT_RETRIES",
            ]);
            if request.backend == rust_motion_cli::RenderBackend::Browser {
                let asset_separator = if cfg!(windows) { ';' } else { ':' };
                std::env::set_var(
                    "RUST_MOTION_BROWSER_ASSETS",
                    project
                        .assets
                        .iter()
                        .map(|asset| asset.path.as_str())
                        .collect::<Vec<_>>()
                        .join(&asset_separator.to_string()),
                );
                let timeline = project
                    .tracks
                    .iter()
                    .flat_map(|track| track.clips.iter())
                    .map(|clip| rust_motion_rasterizer::WebTimelineClip {
                        id: clip.id.clone(),
                        composition: clip.composition.clone(),
                        start: clip.start,
                        duration: clip.duration,
                        props: clip.props.clone(),
                    })
                    .collect::<Vec<_>>();
                std::env::set_var(
                    "RUST_MOTION_BROWSER_TIMELINE",
                    serde_json::to_string(&timeline)?,
                );
                set_optional_browser_env(
                    "RUST_MOTION_BROWSER_IMAGE_FORMAT",
                    project.settings.browser_image_format.as_deref(),
                );
                set_optional_browser_env(
                    "RUST_MOTION_BROWSER_JPEG_QUALITY",
                    project
                        .settings
                        .browser_jpeg_quality
                        .map(|value| value.to_string())
                        .as_deref(),
                );
                set_optional_browser_env(
                    "RUST_MOTION_BROWSER_FRAME_TIMEOUT_MS",
                    project
                        .settings
                        .browser_frame_timeout_ms
                        .map(|value| value.to_string())
                        .as_deref(),
                );
                set_optional_browser_env(
                    "RUST_MOTION_BROWSER_TRANSPORT_RETRIES",
                    project
                        .settings
                        .browser_transport_retries
                        .map(|value| value.to_string())
                        .as_deref(),
                );
                set_optional_browser_env(
                    "RUST_MOTION_BROWSER_TRANSPORT",
                    project
                        .settings
                        .browser_transport
                        .as_deref()
                        .map(str::trim)
                        .map(str::to_ascii_lowercase)
                        .as_deref(),
                );
            }
            rust_motion_cli::execute_project_render_command_with_control(
                &request,
                &project,
                rust_motion_cli::default_render_control(&request),
            )
            .await?;
        }
        Commands::Probe { path, full } => {
            if *full {
                let metadata = rust_motion_cli::parse_media(path, 30.0)?;
                println!("{}", serde_json::to_string_pretty(&metadata)?);
                return Ok(());
            }
            match rust_motion_cli::get_video_metadata(path) {
                Ok(meta) => {
                    println!("{}", serde_json::to_string_pretty(&meta)?);
                }
                Err(e) => {
                    // Try audio probe
                    match rust_motion_cli::get_audio_metadata(path, 30.0) {
                        Ok(audio_meta) => {
                            println!("{}", serde_json::to_string_pretty(&audio_meta)?);
                        }
                        Err(_) => {
                            anyhow::bail!("Probe failed for {path:?}: {e}");
                        }
                    }
                }
            }
        }
        Commands::Serve {
            script,
            props,
            port,
            frame,
            width,
            height,
            fps,
            duration,
        } => {
            rust_motion_cli::serve::run(ServeConfig {
                script: script.clone(),
                props: props.clone(),
                port: *port,
                default_frame: *frame,
                width: *width,
                height: *height,
                fps: *fps,
                duration: *duration,
            })
            .await?;
        }
        Commands::Studio {
            port,
            open,
            project,
        } => {
            rust_motion_cli::studio::run_studio(*port, *open, project.as_deref()).await?;
        }
        Commands::Mcp {
            project,
            port,
            open,
        } => {
            rust_motion_cli::studio::run_mcp(*port, *open, project).await?;
        }

        Commands::Validate {
            project,
            composition,
            script,
            props,
        } => {
            let report = run_validate_with_options(
                project.as_deref(),
                composition.as_deref(),
                script.as_deref(),
                props.as_deref(),
                &validate_options,
            );
            if cli.json || std::env::var_os("RUST_MOTION_JSON").is_some() {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Validation target: {} ({})",
                    report.target, report.target_kind
                );
                println!("Status: {}", if report.ok { "PASSED" } else { "FAILED" });
                if !report.errors.is_empty() {
                    println!("Errors:");
                    for err in &report.errors {
                        println!("  - {err}");
                    }
                }
                if !report.warnings.is_empty() {
                    println!("Warnings:");
                    for warn in &report.warnings {
                        println!("  - {warn}");
                    }
                }
            }
            if !report.ok {
                std::process::exit(EXIT_VALIDATION_ERROR);
            }
        }
        Commands::Inspect {
            target,
            compositions,
            backends,
            codecs,
        } => {
            let json_mode = cli.json || std::env::var_os("RUST_MOTION_JSON").is_some();
            if *backends {
                let list = run_inspect_backends();
                if json_mode {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!("Supported Backends:");
                    for b in list {
                        println!(
                            "  • {} [{}] - {} ({})",
                            b.name, b.tier, b.status, b.description
                        );
                    }
                }
                return Ok(());
            }
            if *codecs {
                let list = run_inspect_codecs();
                if json_mode {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!("Supported Codecs:");
                    for c in list {
                        println!(
                            "  • {} (ext: {}) - {} (available: {})",
                            c.codec,
                            c.extensions.join(", "),
                            if c.is_video { "video" } else { "image" },
                            if c.available { "yes" } else { "no" }
                        );
                    }
                }
                return Ok(());
            }
            if *compositions {
                let list = run_inspect_compositions();
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "compositions": list,
                        }))?
                    );
                } else {
                    println!("Registered Compositions:");
                    for comp in list {
                        println!("  • {comp}");
                    }
                }
                return Ok(());
            }
            if let Some(target_path) = target {
                if target_path.extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Ok(project) = rust_motion_project::Project::load(target_path) {
                        if json_mode {
                            println!("{}", serde_json::to_string_pretty(&project)?);
                        } else {
                            println!("Project: {}", target_path.display());
                            println!("Version: {}", project.version);
                            println!("Composition: {}", project.composition);
                            println!(
                                "Dimensions: {}x{} @ {}fps",
                                project.settings.width,
                                project.settings.height,
                                project.settings.fps
                            );
                            println!("Duration: {} frames", project.settings.duration);
                            println!("Tracks: {}", project.tracks.len());
                            println!("Assets: {}", project.assets.len());
                        }
                        return Ok(());
                    }
                }
                match rust_motion_cli::parse_media(target_path, 30.0) {
                    Ok(meta) => {
                        println!("{}", serde_json::to_string_pretty(&meta)?);
                        return Ok(());
                    }
                    Err(_) => match rust_motion_cli::get_video_metadata(target_path) {
                        Ok(meta) => {
                            println!("{}", serde_json::to_string_pretty(&meta)?);
                            return Ok(());
                        }
                        Err(e) => match rust_motion_cli::get_audio_metadata(target_path, 30.0) {
                            Ok(ameta) => {
                                println!("{}", serde_json::to_string_pretty(&ameta)?);
                                return Ok(());
                            }
                            Err(_) => {
                                anyhow::bail!("Inspect failed for {target_path:?}: {e}");
                            }
                        },
                    },
                }
            } else {
                let b_list = run_inspect_backends();
                let c_list = run_inspect_codecs();
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "backends": b_list,
                            "codecs": c_list,
                        }))?
                    );
                } else {
                    println!("Rust Motion Engine Capabilities");
                    println!("=============================");
                    println!("Backends:");
                    for b in b_list {
                        println!(
                            "  • {} [{}] - {} ({})",
                            b.name, b.tier, b.status, b.description
                        );
                    }
                    println!("\nCodecs:");
                    for c in c_list {
                        println!(
                            "  • {} (ext: {}) - (available: {})",
                            c.codec,
                            c.extensions.join(", "),
                            if c.available { "yes" } else { "no" }
                        );
                    }
                }
            }
        }
        Commands::Doctor => {
            let report = run_doctor();
            if cli.json || std::env::var_os("RUST_MOTION_JSON").is_some() {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Rust Motion Environment Doctor");
                println!("============================");
                println!(
                    "Native:      AVAILABLE ({})",
                    report.native_encoders.join(", ")
                );
                println!(
                    "Node.js:     {} ({})",
                    if report.node.available {
                        "AVAILABLE"
                    } else {
                        "OPTIONAL"
                    },
                    report.node.version.as_deref().unwrap_or("not found")
                );
                println!(
                    "Temp Dir:    {} (writable: {})",
                    report.temp_dir.path, report.temp_dir.writable
                );
                println!("GPU:         {}", report.gpu.summary());
                println!("HW Accel:    {}", report.hw_accel);
                println!("Codecs:      {}", report.supported_codecs.join(", "));
                println!("----------------------------");
                println!(
                    "System Status: {}",
                    if report.ok {
                        "READY"
                    } else {
                        "INCOMPLETE (writable temp dir missing)"
                    }
                );
            }
            if !report.ok {
                std::process::exit(EXIT_MISSING_DEPENDENCY);
            }
        }
    }

    Ok(())
}

fn set_optional_browser_env(name: &str, value: Option<&str>) {
    if let Some(value) = value {
        std::env::set_var(name, value);
    } else {
        std::env::remove_var(name);
    }
}

fn unique_temp_props_path() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "rust-motion-project-props-{}-{nanos}-{seq}.json",
        std::process::id()
    ))
}

struct TempFileGuard(std::path::PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct BrowserEnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl BrowserEnvGuard {
    fn capture(names: &[&'static str]) -> Self {
        Self(
            names
                .iter()
                .map(|&name| (name, std::env::var_os(name)))
                .collect(),
        )
    }
}

impl Drop for BrowserEnvGuard {
    fn drop(&mut self) {
        for (name, value) in self.0.drain(..) {
            restore_browser_env(name, value);
        }
    }
}

fn restore_browser_env(name: &str, value: Option<std::ffi::OsString>) {
    match value {
        Some(value) => std::env::set_var(name, value),
        None => std::env::remove_var(name),
    }
}
