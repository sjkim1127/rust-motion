//! Input validation for project files, scripts, compositions, and render options.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::args::{
    resolve_hybrid_backend, RenderBackend, RenderCodec, RenderRequest, ValidationError,
};
use crate::composition::{
    built_in_registry, Composition, CompositionRegistry, NativeCompositionContext,
    TimeEventSchedule,
};
use crate::composition_shim::uses_project_timeline;
use rust_motion_project::{BackendKind, Project};
use rust_motion_rasterizer::{validate_wgsl_shader, SHADER_PLACEHOLDER_WARNING};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ValidationReport {
    pub ok: bool,
    pub target_kind: String,
    pub target: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub details: serde_json::Value,
}

/// The inputs of a render that decide what a script or composition produces. The defaults are
/// those of `render`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ValidateOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Length in frames.
    pub duration: u32,
    /// Directories a script may read files from, in place of its own (`--sandbox-root`).
    pub sandbox_roots: Vec<PathBuf>,
    /// Let a script read any file (`--permissive`).
    pub permissive: bool,
}

impl Default for ValidateOptions {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30.0,
            duration: 150,
            sandbox_roots: Vec::new(),
            permissive: false,
        }
    }
}

/// [`run_validate_with_options`] with the default size, frame rate and duration of `render`.
pub fn run_validate(
    project_path: Option<&Path>,
    composition: Option<&str>,
    script_path: Option<&Path>,
    props_path: Option<&Path>,
) -> ValidationReport {
    run_validate_with_options(
        project_path,
        composition,
        script_path,
        props_path,
        &ValidateOptions::default(),
    )
}

/// Validate inputs (project file, Rhai script, or composition) before rendering.
///
/// The composition is loaded as `render` loads it and the scene of every frame of its duration is
/// produced, so that script errors are found on the frame they happen, and every `shader()`
/// source is compiled. Nothing is drawn or written, and no GPU is needed. A project brings its
/// own settings, so `options` applies to scripts and compositions only.
pub fn run_validate_with_options(
    project_path: Option<&Path>,
    composition: Option<&str>,
    script_path: Option<&Path>,
    props_path: Option<&Path>,
    options: &ValidateOptions,
) -> ValidationReport {
    let mut report = ValidationReport {
        ok: false,
        target_kind: "none".into(),
        target: "none".into(),
        errors: Vec::new(),
        warnings: Vec::new(),
        details: serde_json::json!({}),
    };

    if let Some(path) = project_path {
        report.target_kind = "project".into();
        report.target = path.display().to_string();
        validate_project(path, &mut report);
    } else if let Some(path) = script_path {
        report.target_kind = "script".into();
        report.target = path.display().to_string();
        if path.exists() {
            validate_script(
                &render_request(options, None, Some(path), props_path),
                &mut report,
            );
        } else {
            report
                .errors
                .push(format!("Script file does not exist: {}", report.target));
        }
    } else if let Some(id) = composition {
        report.target_kind = "composition".into();
        report.target = id.to_string();
        validate_composition(
            &render_request(options, Some(id), None, props_path),
            &mut report,
        );
    } else {
        report.errors.push(
            "No target specified for validation (specify --project, --script, or --composition)"
                .into(),
        );
    }

    report.ok = report.errors.is_empty();
    report
}

/// The render that validating a script or composition stands for.
fn render_request(
    options: &ValidateOptions,
    composition: Option<&str>,
    script: Option<&Path>,
    props: Option<&Path>,
) -> RenderRequest {
    RenderRequest {
        composition: composition.map(String::from),
        script: script.map(Path::to_path_buf),
        props: props.map(Path::to_path_buf),
        output: PathBuf::new(),
        audio: Vec::new(),
        width: options.width,
        height: options.height,
        scale: 1.0,
        fps: options.fps,
        duration: options.duration,
        backend: RenderBackend::Native,
        // A still has no rules about even dimensions, which depend on the output codec.
        codec: RenderCodec::Png,
        frame_start: 0,
        frame_end: None,
        frame_step: 1,
        concurrency: None,
        timeout_seconds: None,
        crf: 18,
        preset: "fast".into(),
        hw_accel: rust_motion_rasterizer::HwAccel::Auto,
        encoder: rust_motion_rasterizer::EncoderBackend::Auto,
        sandbox_roots: options.sandbox_roots.clone(),
        permissive: options.permissive,
    }
}

/// The props and context a render of `request` hands to its composition.
fn render_inputs(
    request: &RenderRequest,
) -> Result<(serde_json::Value, NativeCompositionContext), String> {
    validate_render_params_for_codec(
        request.composition.as_deref().unwrap_or("RhaiScript"),
        request.props.as_ref(),
        request.width,
        request.height,
        request.fps,
        request.duration,
        request.codec,
    )
    .map_err(|error| error.to_string())?;
    let props =
        crate::render::load_props(request.props.as_deref()).map_err(|error| error.to_string())?;
    let context = NativeCompositionContext {
        width: request.width,
        height: request.height,
        fps: request.fps,
        duration_in_frames: request.duration,
    };
    Ok((props, context))
}

#[cfg(feature = "rhai")]
fn validate_script(request: &RenderRequest, report: &mut ValidationReport) {
    let (props, context) = match render_inputs(request) {
        Ok(inputs) => inputs,
        Err(error) => return report.errors.push(error),
    };
    match crate::render::load_script_composition(request) {
        Ok(Some(composition)) => {
            report.details = serde_json::json!({ "syntax_valid": true });
            evaluate(
                &composition,
                &props,
                context,
                TimeEventSchedule::default(),
                report,
            );
        }
        Ok(None) => report.errors.push("No script to validate".into()),
        Err(error) => report.errors.push(error.to_string()),
    }
}

#[cfg(not(feature = "rhai"))]
fn validate_script(_request: &RenderRequest, report: &mut ValidationReport) {
    report
        .errors
        .push("Rhai support is not compiled in, so the script cannot be evaluated".into());
}

fn validate_composition(request: &RenderRequest, report: &mut ValidationReport) {
    let registry = built_in_registry();
    let id = request.composition.as_deref().unwrap_or_default();
    let Ok(composition) = registry.get(id) else {
        report
            .errors
            .push(format!("Composition '{id}' not found in built-in registry"));
        return;
    };
    report.details = serde_json::json!({ "registered": true });
    match render_inputs(request) {
        Ok((props, context)) => evaluate(
            composition,
            &props,
            context,
            TimeEventSchedule::default(),
            report,
        ),
        Err(error) => report.errors.push(error),
    }
}

/// Produces the scene of every frame of a composition, as a render of it would, and compiles its
/// shader sources. The first failure ends the evaluation.
fn evaluate(
    composition: &dyn Composition,
    props: &serde_json::Value,
    context: NativeCompositionContext,
    events: TimeEventSchedule,
    report: &mut ValidationReport,
) {
    let mut compiled = HashSet::new();
    let run = || -> Result<(), String> {
        let prepared = composition
            .prepare_with_time_events(props, context, events)
            .map_err(|error| error.to_string())?;
        for frame in 0..context.duration_in_frames {
            let at_frame = |error: String| format!("frame {frame}: {error}");
            let scene = prepared
                .render(frame)
                .map_err(|error| at_frame(error.to_string()))?;
            for source in scene.shader_sources() {
                if !compiled.contains(source) {
                    validate_wgsl_shader(source).map_err(|error| at_frame(error.to_string()))?;
                    compiled.insert(source.to_string());
                }
            }
            if frame == 0 {
                prepared.audio_tracks().map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    };
    match run() {
        Ok(()) => report.details["frames_evaluated"] = context.duration_in_frames.into(),
        Err(error) => report.errors.push(error),
    }
    if !compiled.is_empty() {
        report.warnings.push(SHADER_PLACEHOLDER_WARNING.into());
    }
}

fn validate_project(path: &Path, report: &mut ValidationReport) {
    let mut project = match Project::load(path) {
        Ok(project) => project,
        Err(e) => return report.errors.push(format!("Project parse error: {e}")),
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = project.validate_asset_files(parent) {
            report.errors.push(format!("Asset validation error: {e}"));
        }
        project.resolve_local_asset_paths(parent);
    }
    if project.settings.duration == 0 {
        report
            .errors
            .push("Project settings duration must be greater than 0".into());
    }
    if project.settings.fps <= 0.0 {
        report
            .errors
            .push("Project settings fps must be greater than 0".into());
    }
    if project.settings.width == 0 || project.settings.height == 0 {
        report
            .errors
            .push("Project settings dimensions must be greater than 0".into());
    }
    report.details = serde_json::json!({
        "version": project.version,
        "composition": project.composition,
        "width": project.settings.width,
        "height": project.settings.height,
        "fps": project.settings.fps,
        "duration": project.settings.duration,
        "tracks_count": project.tracks.len(),
        "assets_count": project.assets.len(),
        "events_count": project.events.len(),
    });
    if report.errors.is_empty() {
        evaluate_project(&project, report);
    }
}

/// Evaluates the composition of a project as `render-project` renders it.
fn evaluate_project(project: &Project, report: &mut ValidationReport) {
    let backend = match project.settings.backend {
        BackendKind::Native => RenderBackend::Native,
        BackendKind::Browser => RenderBackend::Browser,
        BackendKind::Gpu => RenderBackend::Gpu,
        BackendKind::Auto => RenderBackend::Auto,
    };
    let registry: Result<CompositionRegistry, _> =
        if uses_project_timeline(backend, !project.tracks.is_empty()) {
            crate::render::project_timeline_registry(project)
        } else {
            Ok(built_in_registry())
        };
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => return report.errors.push(error.to_string()),
    };
    if resolve_hybrid_backend(backend, Some(&project.composition), None, &registry)
        == RenderBackend::Browser
    {
        report.warnings.push(
            "the browser backend produces this project's scenes in the browser; \
             they were not evaluated"
                .into(),
        );
        return;
    }
    let composition = match registry.get(&project.composition) {
        Ok(composition) => composition,
        Err(error) => return report.errors.push(error.to_string()),
    };
    let events = match TimeEventSchedule::new(project.events.clone()) {
        Ok(events) => events,
        Err(error) => return report.errors.push(error.to_string()),
    };
    let context = NativeCompositionContext {
        width: project.settings.width,
        height: project.settings.height,
        fps: project.settings.fps,
        duration_in_frames: project.settings.duration,
    };
    evaluate(composition, &project.props, context, events, report);
}

/// Validates that a render request selects exactly one available composition source.
pub fn validate_composition_source(
    composition: Option<&str>,
    script: Option<&PathBuf>,
) -> Result<(), ValidationError> {
    match (composition, script) {
        (None, None) => Err(ValidationError::MissingCompositionSource),
        (Some(_), Some(_)) => Err(ValidationError::ConflictingCompositionSources),
        (Some(composition), None) if composition.trim().is_empty() => {
            Err(ValidationError::EmptyComposition)
        }
        (Some(_), None) => Ok(()),
        (None, Some(path)) if !path.is_file() => {
            Err(ValidationError::ScriptFileNotFound(path.clone()))
        }
        (None, Some(_)) => Ok(()),
    }
}

/// Validates command-line parameters prior to launching the renderer.
pub fn validate_render_params(
    composition: &str,
    props: Option<&PathBuf>,
    width: u32,
    height: u32,
    fps: f64,
    duration: u32,
) -> Result<(), ValidationError> {
    validate_render_params_for_codec(
        composition,
        props,
        width,
        height,
        fps,
        duration,
        RenderCodec::H264,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_render_params_for_codec(
    composition: &str,
    props: Option<&PathBuf>,
    width: u32,
    height: u32,
    fps: f64,
    duration: u32,
    codec: RenderCodec,
) -> Result<(), ValidationError> {
    if composition.trim().is_empty() {
        return Err(ValidationError::EmptyComposition);
    }
    if let Some(path) = props {
        if !path.is_file() {
            return Err(ValidationError::PropsFileNotFound(path.clone()));
        }
    }
    if width == 0 || height == 0 {
        return Err(ValidationError::InvalidZeroResolution(width, height));
    }
    let requires_even_dimensions = matches!(
        codec,
        RenderCodec::H264
            | RenderCodec::H265
            | RenderCodec::Vp9
            | RenderCodec::Av1
            | RenderCodec::ProRes
    );
    if requires_even_dimensions && (!width.is_multiple_of(2) || !height.is_multiple_of(2)) {
        return Err(ValidationError::InvalidOddResolution(width, height));
    }
    if !fps.is_finite() || fps <= 0.0 {
        return Err(ValidationError::InvalidFps(fps.to_string()));
    }
    if duration == 0 {
        return Err(ValidationError::InvalidDuration(duration));
    }
    Ok(())
}

pub(crate) fn validate_render_options(
    request: &RenderRequest,
) -> Result<(u32, u32), ValidationError> {
    if !request.scale.is_finite() || request.scale <= 0.0 {
        return Err(ValidationError::InvalidScale(request.scale.to_string()));
    }
    if request.frame_step == 0 {
        return Err(ValidationError::InvalidFrameStep(request.frame_step));
    }
    if request.concurrency == Some(0) {
        return Err(ValidationError::InvalidConcurrency);
    }
    if request.frame_step > 1 && request.codec.still_format().is_some() {
        return Err(ValidationError::InvalidFrameStep(request.frame_step));
    }
    let end = request.frame_end.unwrap_or_else(|| {
        if request.codec.still_format().is_some() {
            request.frame_start
        } else {
            request.duration.saturating_sub(1)
        }
    });
    if request.frame_start > end || end >= request.duration {
        return Err(ValidationError::InvalidFrameRange {
            start: request.frame_start,
            end,
            duration: request.duration,
        });
    }
    if request.timeout_seconds == Some(0) {
        return Err(ValidationError::InvalidTimeout);
    }
    if request.codec.still_format().is_some() && end != request.frame_start {
        return Err(ValidationError::InvalidFrameRange {
            start: request.frame_start,
            end,
            duration: request.duration,
        });
    }
    let max_crf = match request.codec {
        RenderCodec::H264 | RenderCodec::H265 => Some(51),
        RenderCodec::Vp9 | RenderCodec::Av1 => Some(63),
        RenderCodec::ProRes
        | RenderCodec::Gif
        | RenderCodec::Lossless
        | RenderCodec::Png
        | RenderCodec::Jpeg
        | RenderCodec::Webp => None,
    };
    if max_crf.is_some_and(|max| request.crf > max) {
        return Err(ValidationError::InvalidCrf {
            codec: format!("{:?}", request.codec),
            value: request.crf,
            range: format!("0..={}", max_crf.expect("checked above")),
        });
    }
    if matches!(request.codec, RenderCodec::H264 | RenderCodec::H265)
        && !matches!(
            request.preset.as_str(),
            "ultrafast"
                | "superfast"
                | "veryfast"
                | "faster"
                | "fast"
                | "medium"
                | "slow"
                | "slower"
                | "veryslow"
                | "placebo"
        )
    {
        return Err(ValidationError::InvalidPreset(request.preset.clone()));
    }
    let actual = request
        .output
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let expected = request.codec.extensions();
    if !expected.contains(&actual.as_str()) {
        return Err(ValidationError::InvalidOutputExtension {
            codec: format!("{:?}", request.codec),
            actual,
            expected: expected.join(" or ."),
        });
    }
    if !request.audio.is_empty()
        && (request.codec.still_format().is_some()
            || matches!(request.codec, RenderCodec::Gif | RenderCodec::Lossless))
    {
        return Err(ValidationError::AudioNotSupported(format!(
            "{:?}",
            request.codec
        )));
    }
    Ok((request.frame_start, end))
}
