//! `rust-motion vector` — agent-friendly CLI front end for the experimental VEX IR.
//!
//! Every subcommand uses the existing CLI exit-code contract:
//! 0 success, 1 I/O or general failure, 2 argument errors (clap), 4 parse/validation/binary errors.
//! With `--json` (or `RUST_MOTION_JSON=1`), stdout is always one structured JSON object.

use crate::args::{VectorCommands, EXIT_GENERAL_ERROR, EXIT_VALIDATION_ERROR};
use rust_motion_vex::binary::{self, ContainerInfo, VERSION_MAJOR, VERSION_MINOR};
use rust_motion_vex::limits::{MAX_BINARY_BYTES, MAX_SOURCE_BYTES};
use rust_motion_vex::{compile_scene, dsl, json as json_hir, Diagnostic, ErrorCode, Lir, Scene};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// A failed vector CLI invocation: prints either structured diagnostics (JSON mode) or concise
/// human diagnostics on stderr, then exits with `exit_code`.
#[derive(Debug)]
pub struct VectorFailure {
    pub exit_code: i32,
    pub input: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
}

impl VectorFailure {
    fn validation(input: &Path, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            exit_code: EXIT_VALIDATION_ERROR,
            input: Some(input.display().to_string()),
            diagnostics,
        }
    }

    fn io(input: &Path, message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_GENERAL_ERROR,
            input: Some(input.display().to_string()),
            diagnostics: vec![Diagnostic::new(ErrorCode::Io, message)],
        }
    }

    /// Write the failure to stdout (JSON) or stderr (human).
    pub fn emit(&self, json_mode: bool) {
        if json_mode {
            let payload = json!({
                "ok": false,
                "input": self.input,
                "diagnostics": self.diagnostics,
            });
            match serde_json::to_string_pretty(&payload) {
                Ok(text) => println!("{text}"),
                Err(error) => {
                    println!("{{\"ok\":false,\"error\":\"failed to serialize error: {error}\"}}")
                }
            }
        } else {
            for diagnostic in &self.diagnostics {
                eprintln!("error: {diagnostic}");
            }
        }
    }
}

/// Run one `rust-motion vector` subcommand. Success output is written to stdout.
pub fn run(command: &VectorCommands, json_mode: bool) -> Result<(), VectorFailure> {
    match command {
        VectorCommands::Check { input } => run_check(input, json_mode),
        VectorCommands::Compile { input, output } => {
            run_compile(input, output.as_deref(), json_mode)
        }
        VectorCommands::Inspect { input } => run_inspect(input, json_mode),
        VectorCommands::Fmt { input, write } => run_fmt(input, *write, json_mode),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Dsl,
    Json,
    Binary,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Dsl => "dsl",
            Self::Json => "json",
            Self::Binary => "binary",
        }
    }
}

enum LoadedTarget {
    Source { format: Format, lir: Lir },
    Binary { info: ContainerInfo, lir: Lir },
}

impl LoadedTarget {
    fn format(&self) -> Format {
        match self {
            Self::Source { format, .. } => *format,
            Self::Binary { .. } => Format::Binary,
        }
    }

    fn lir(&self) -> &Lir {
        match self {
            Self::Source { lir, .. } => lir,
            Self::Binary { lir, .. } => lir,
        }
    }

    fn container(&self) -> Option<&ContainerInfo> {
        match self {
            Self::Source { .. } => None,
            Self::Binary { info, .. } => Some(info),
        }
    }
}

fn detect_format(path: &Path, bytes: &[u8]) -> Format {
    if bytes.starts_with(&binary::MAGIC) {
        return Format::Binary;
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "json" => Format::Json,
        "vext" => Format::Dsl,
        "vex" => Format::Binary,
        _ => {
            if let Some(first) = bytes.iter().find(|byte| !byte.is_ascii_whitespace()) {
                if *first == b'{' {
                    Format::Json
                } else {
                    Format::Dsl
                }
            } else {
                Format::Dsl
            }
        }
    }
}

fn read_input(input: &Path) -> Result<Vec<u8>, VectorFailure> {
    let metadata = fs::metadata(input).map_err(|error| {
        VectorFailure::io(input, format!("cannot read '{}': {error}", input.display()))
    })?;
    if metadata.len() > MAX_BINARY_BYTES as u64 {
        return Err(VectorFailure::validation(
            input,
            vec![Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!(
                    "file is {} bytes; the v1 limit is {MAX_BINARY_BYTES} bytes",
                    metadata.len()
                ),
            )],
        ));
    }
    fs::read(input).map_err(|error| {
        VectorFailure::io(input, format!("cannot read '{}': {error}", input.display()))
    })
}

fn utf8_text(input: &Path, bytes: &[u8]) -> Result<String, VectorFailure> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(error) => Err(VectorFailure::validation(
            input,
            vec![Diagnostic::new(
                ErrorCode::ParseInvalidUtf8,
                format!("text input is not valid UTF-8: {error}"),
            )
            .with_hint("VEX DSL and JSON HIR sources must be UTF-8")],
        )),
    }
}

fn parse_scene_source(input: &Path) -> Result<(Format, String, Scene), VectorFailure> {
    let bytes = read_input(input)?;
    let format = detect_format(input, &bytes);
    if format == Format::Binary {
        return Err(VectorFailure::validation(
            input,
            vec![
                Diagnostic::new(
                    ErrorCode::ValidateStructure,
                    "input is not a text VEX source (it looks like a compiled VEX binary)",
                )
                .with_hint(
                    "compile and fmt accept .vext DSL or .vex.json HIR source; use check/inspect for .vex binaries",
                ),
            ],
        ));
    }
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(VectorFailure::validation(
            input,
            vec![Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!(
                    "source is {} bytes; the v1 limit is {MAX_SOURCE_BYTES} bytes",
                    bytes.len()
                ),
            )],
        ));
    }
    let text = utf8_text(input, &bytes)?;
    let scene = if format == Format::Dsl {
        dsl::parse(&text)
    } else {
        json_hir::parse(&text)
    }
    .map_err(|diagnostics| VectorFailure::validation(input, diagnostics))?;
    Ok((format, text, scene))
}

fn load_any(input: &Path) -> Result<LoadedTarget, VectorFailure> {
    let bytes = read_input(input)?;
    match detect_format(input, &bytes) {
        Format::Binary => {
            let info = binary::inspect(&bytes)
                .map_err(|diagnostic| VectorFailure::validation(input, vec![diagnostic]))?;
            let lir = binary::decode(&bytes)
                .map_err(|diagnostic| VectorFailure::validation(input, vec![diagnostic]))?;
            Ok(LoadedTarget::Binary { info, lir })
        }
        format @ (Format::Dsl | Format::Json) => {
            if bytes.len() > MAX_SOURCE_BYTES {
                return Err(VectorFailure::validation(
                    input,
                    vec![Diagnostic::new(
                        ErrorCode::ValidateLimit,
                        format!(
                            "source is {} bytes; the v1 limit is {MAX_SOURCE_BYTES} bytes",
                            bytes.len()
                        ),
                    )],
                ));
            }
            let text = utf8_text(input, &bytes)?;
            let scene = if format == Format::Dsl {
                dsl::parse(&text)
            } else {
                json_hir::parse(&text)
            }
            .map_err(|diagnostics| VectorFailure::validation(input, diagnostics))?;
            let lir = compile_scene(&scene)
                .map_err(|diagnostics| VectorFailure::validation(input, diagnostics))?;
            Ok(LoadedTarget::Source { format, lir })
        }
    }
}

fn scene_json(lir: &Lir) -> Value {
    json!({
        "width": lir.width,
        "height": lir.height,
        "fps": { "num": lir.fps.num, "den": lir.fps.den },
        "duration_frames": lir.duration_frames,
        "background": lir.background.to_hex(),
    })
}

fn stats_json(lir: &Lir) -> Value {
    let stats = lir.stats();
    json!({
        "nodes": stats.nodes,
        "groups": stats.groups,
        "shapes": stats.shapes,
        "layers": stats.layers,
        "transforms": stats.transforms,
        "geometries": stats.geometries,
        "fills": stats.fills,
        "strokes": stats.strokes,
        "path_commands": stats.path_commands,
        "commands": stats.commands,
        "tracks": stats.tracks,
        "keyframes": stats.keyframes,
    })
}

fn timeline_json(lir: &Lir) -> Value {
    let tracks: Vec<Value> = lir
        .tracks
        .iter()
        .map(|track| {
            json!({
                "target_kind": track.target.kind_name(),
                "target_index": track.target.index(),
                "keyframe_count": track.keyframes.len(),
            })
        })
        .collect();
    json!({
        "track_count": lir.tracks.len(),
        "keyframe_count": lir.tracks.iter().map(|track| track.keyframes.len()).sum::<usize>(),
        "tracks": tracks,
    })
}

fn container_json(info: &ContainerInfo) -> Value {
    serde_json::to_value(info)
        .unwrap_or_else(|_| json!({ "error": "failed to serialize container" }))
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(error) => {
            println!("{{\"ok\":false,\"error\":\"failed to serialize report: {error}\"}}")
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn human_scene_line(lir: &Lir) -> String {
    format!(
        "{}x{} @ {}/{} fps, {} frame(s), background {}",
        lir.width,
        lir.height,
        lir.fps.num,
        lir.fps.den,
        lir.duration_frames,
        lir.background.to_hex()
    )
}

fn run_check(input: &Path, json_mode: bool) -> Result<(), VectorFailure> {
    let loaded = load_any(input)?;
    let lir = loaded.lir();
    let report = json!({
        "ok": true,
        "valid": true,
        "input": input.display().to_string(),
        "source_format": loaded.format().name(),
        "scene": scene_json(lir),
        "stats": stats_json(lir),
        "container": loaded.container().map(container_json),
    });
    if json_mode {
        print_json(&report);
    } else {
        let stats = lir.stats();
        println!(
            "OK: {} ({}) - {}; {} node(s), {} track(s)",
            input.display(),
            loaded.format().name(),
            human_scene_line(lir),
            stats.nodes,
            stats.tracks
        );
    }
    Ok(())
}

fn resolve_output(input: &Path, requested: Option<&Path>) -> Result<PathBuf, VectorFailure> {
    if let Some(path) = requested {
        return Ok(path.to_path_buf());
    }
    let derived = input.with_extension("vex");
    if derived == input {
        return Err(VectorFailure::io(
            input,
            format!(
                "cannot derive an output path for '{}'; pass --output",
                input.display()
            ),
        ));
    }
    Ok(derived)
}

fn same_file(input: &Path, output: &Path) -> bool {
    if input == output {
        return true;
    }
    match (fs::canonicalize(input), fs::canonicalize(output)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn run_compile(input: &Path, output: Option<&Path>, json_mode: bool) -> Result<(), VectorFailure> {
    let (format, _text, scene) = parse_scene_source(input)?;
    let lir = compile_scene(&scene)
        .map_err(|diagnostics| VectorFailure::validation(input, diagnostics))?;
    let compiled = binary::encode(&lir)
        .map_err(|diagnostic| VectorFailure::validation(input, vec![diagnostic]))?;
    let output_path = resolve_output(input, output)?;
    if same_file(input, &output_path) {
        return Err(VectorFailure::io(
            input,
            format!(
                "compilation output '{}' would overwrite the input; pass a different --output",
                output_path.display()
            ),
        ));
    }
    fs::write(&output_path, &compiled).map_err(|error| {
        VectorFailure::io(
            input,
            format!("cannot write '{}': {error}", output_path.display()),
        )
    })?;
    let sha256 = hex(&Sha256::digest(&compiled));
    let report = json!({
        "ok": true,
        "input": input.display().to_string(),
        "output": output_path.display().to_string(),
        "source_format": format.name(),
        "binary_format": {
            "magic": "VEXB",
            "major": VERSION_MAJOR,
            "minor": VERSION_MINOR,
        },
        "bytes": compiled.len(),
        "sha256": sha256,
        "scene": scene_json(&lir),
        "stats": stats_json(&lir),
    });
    if json_mode {
        print_json(&report);
    } else {
        println!(
            "Compiled {} -> {} ({} bytes, sha256 {})",
            input.display(),
            output_path.display(),
            compiled.len(),
            sha256
        );
    }
    Ok(())
}

fn run_inspect(input: &Path, json_mode: bool) -> Result<(), VectorFailure> {
    let loaded = load_any(input)?;
    let lir = loaded.lir();
    let report = json!({
        "ok": true,
        "input": input.display().to_string(),
        "source_format": loaded.format().name(),
        "scene": scene_json(lir),
        "stats": stats_json(lir),
        "timeline": timeline_json(lir),
        "container": loaded.container().map(container_json),
    });
    if json_mode {
        print_json(&report);
    } else {
        let stats = lir.stats();
        println!(
            "VEX scene: {} ({})",
            input.display(),
            loaded.format().name()
        );
        println!("  Scene: {}", human_scene_line(lir));
        println!(
            "  Tables: {} node(s) ({} group(s), {} shape(s)); {} geometry, {} fill, {} stroke, {} path command(s), {} command(s)",
            stats.nodes,
            stats.groups,
            stats.shapes,
            stats.geometries,
            stats.fills,
            stats.strokes,
            stats.path_commands,
            stats.commands
        );
        println!(
            "  Timeline: {} track(s), {} keyframe(s)",
            stats.tracks, stats.keyframes
        );
        if let Some(info) = loaded.container() {
            println!(
                "  Container: {} v{}.{}, {} bytes, sha256 {}",
                info.magic,
                info.version.major,
                info.version.minor,
                info.file_bytes,
                info.file_sha256
            );
            println!("  Sections:");
            for section in &info.sections {
                println!(
                    "    {:<12} offset={:<8} size={:<8} count={:<6} record={} bytes",
                    section.kind, section.offset, section.size, section.count, section.record_size
                );
            }
        }
    }
    Ok(())
}

fn run_fmt(input: &Path, write: bool, json_mode: bool) -> Result<(), VectorFailure> {
    let (format, original, scene) = parse_scene_source(input)?;
    let formatted = dsl::format_scene(&scene);
    let changed = original != formatted;
    if write {
        if format != Format::Dsl {
            return Err(VectorFailure::validation(
                input,
                vec![Diagnostic::new(
                    ErrorCode::ValidateStructure,
                    "`fmt --write` only rewrites VEX text DSL files",
                )
                .with_hint(
                    "for JSON HIR input, run `vector fmt` without --write to print canonical DSL",
                )],
            ));
        }
        if changed {
            fs::write(input, formatted.as_bytes()).map_err(|error| {
                VectorFailure::io(
                    input,
                    format!("cannot write '{}': {error}", input.display()),
                )
            })?;
        }
        let report = json!({
            "ok": true,
            "input": input.display().to_string(),
            "source_format": "dsl",
            "changed": changed,
        });
        if json_mode {
            print_json(&report);
        } else if changed {
            println!("Formatted {}", input.display());
        } else {
            println!("Already canonical: {}", input.display());
        }
    } else if json_mode {
        let report = json!({
            "ok": true,
            "input": input.display().to_string(),
            "source_format": format.name(),
            "changed": changed,
            "source": formatted,
        });
        print_json(&report);
    } else {
        print!("{formatted}");
    }
    Ok(())
}
