//! JSON HIR front end.
//!
//! JSON HIR is the language-neutral form of the same typed model accepted by the DSL. It is
//! described by `schemas/vex-hir-v1.schema.json`. Deserialization rejects unknown fields and the
//! same validator catches semantic issues, so a scene is valid or invalid identically in both
//! front ends.

use crate::error::{Diagnostic, ErrorCode, Span};
use crate::hir::Scene;
use crate::limits::MAX_SOURCE_BYTES;
use crate::validate::validate_scene;

/// Parse a JSON HIR document into a validated scene.
pub fn parse(source: &str) -> Result<Scene, Vec<Diagnostic>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(vec![Diagnostic::new(
            ErrorCode::ValidateLimit,
            format!(
                "source is {} bytes; the v1 limit is {MAX_SOURCE_BYTES} bytes",
                source.len()
            ),
        )]);
    }
    match serde_json::from_str::<Scene>(source) {
        Ok(scene) => {
            let diagnostics = validate_scene(&scene);
            if diagnostics.is_empty() {
                Ok(scene)
            } else {
                Err(diagnostics)
            }
        }
        Err(error) => Err(vec![json_error(source, &error)]),
    }
}

fn json_error(source: &str, error: &serde_json::Error) -> Diagnostic {
    let code = match error.classify() {
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
            ErrorCode::JsonSyntax
        }
        serde_json::error::Category::Data => ErrorCode::JsonSchema,
        serde_json::error::Category::Io => ErrorCode::JsonSyntax,
    };
    let line = error.line().max(1) as u32;
    let column = error.column().max(1) as u32;
    let offset = byte_offset_for_line_column(source, line, column);
    let mut diagnostic = Diagnostic::new(code, error.to_string());
    if offset <= source.len() {
        diagnostic = diagnostic.with_span(Span::new(offset, 0, line, column));
    }
    if code == ErrorCode::JsonSchema {
        diagnostic = diagnostic
            .with_hint("JSON HIR accepts only typed v1 fields; see schemas/vex-hir-v1.schema.json");
    }
    diagnostic
}

fn byte_offset_for_line_column(source: &str, line: u32, column: u32) -> usize {
    let mut current_line = 1u32;
    let mut line_start = 0usize;
    for (index, ch) in source.char_indices() {
        if current_line == line {
            break;
        }
        if ch == '\n' {
            current_line += 1;
            line_start = index + 1;
        }
    }
    if current_line != line {
        return source.len();
    }
    let mut offset = line_start;
    for (column_seen, ch) in (1u32..).zip(source[line_start..].chars()) {
        if column_seen >= column || ch == '\n' {
            break;
        }
        offset += ch.len_utf8();
    }
    offset.min(source.len())
}
