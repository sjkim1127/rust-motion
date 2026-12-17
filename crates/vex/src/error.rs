//! Structured diagnostics shared by every VEX front end and the binary decoder.
//!
//! Codes are stable strings in the v1 specification. Diagnostics are plain data so the CLI and
//! embedders can serialize them as JSON without depending on Rust error formatting.

use serde::{Serialize, Serializer};
use std::fmt;

/// Stable, machine-readable diagnostic codes for VEX v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    // Text DSL lexer/parser.
    ParseUnexpectedToken,
    ParseUnexpectedEof,
    ParseInvalidNumber,
    ParseInvalidColor,
    ParseInvalidDimension,
    ParseInvalidUtf8,
    // JSON HIR front end.
    JsonSyntax,
    JsonSchema,
    // Semantic validation (HIR, DSL, JSON and decoded LIR).
    ValidateVersion,
    ValidateDimensions,
    ValidateFps,
    ValidateDuration,
    ValidateId,
    ValidateDuplicateId,
    ValidateNumber,
    ValidateGeometry,
    ValidatePath,
    ValidatePaint,
    ValidateAnimation,
    ValidateUnknownTarget,
    ValidateLimit,
    ValidateDuplicateProperty,
    ValidateDuplicateTrack,
    ValidateStructure,
    // Binary container/decoder.
    BinaryMagic,
    BinaryVersion,
    BinaryFlags,
    BinaryTruncated,
    BinaryChecksum,
    BinarySection,
    BinaryAlignment,
    BinaryUtf8,
    BinaryRange,
    BinaryTrailingBytes,
    BinaryReservedValue,
    // Runtime/evaluation and CLI I/O.
    FrameOutOfRange,
    Io,
}

impl ErrorCode {
    /// The canonical `VEX_*` code string written to JSON and documentation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ParseUnexpectedToken => "VEX_PARSE_UNEXPECTED_TOKEN",
            Self::ParseUnexpectedEof => "VEX_PARSE_UNEXPECTED_EOF",
            Self::ParseInvalidNumber => "VEX_PARSE_INVALID_NUMBER",
            Self::ParseInvalidColor => "VEX_PARSE_INVALID_COLOR",
            Self::ParseInvalidDimension => "VEX_PARSE_INVALID_DIMENSION",
            Self::ParseInvalidUtf8 => "VEX_PARSE_INVALID_UTF8",
            Self::JsonSyntax => "VEX_JSON_SYNTAX",
            Self::JsonSchema => "VEX_JSON_SCHEMA",
            Self::ValidateVersion => "VEX_VALIDATE_VERSION",
            Self::ValidateDimensions => "VEX_VALIDATE_DIMENSIONS",
            Self::ValidateFps => "VEX_VALIDATE_FPS",
            Self::ValidateDuration => "VEX_VALIDATE_DURATION",
            Self::ValidateId => "VEX_VALIDATE_ID",
            Self::ValidateDuplicateId => "VEX_VALIDATE_DUPLICATE_ID",
            Self::ValidateNumber => "VEX_VALIDATE_NUMBER",
            Self::ValidateGeometry => "VEX_VALIDATE_GEOMETRY",
            Self::ValidatePath => "VEX_VALIDATE_PATH",
            Self::ValidatePaint => "VEX_VALIDATE_PAINT",
            Self::ValidateAnimation => "VEX_VALIDATE_ANIMATION",
            Self::ValidateUnknownTarget => "VEX_VALIDATE_UNKNOWN_TARGET",
            Self::ValidateLimit => "VEX_VALIDATE_LIMIT",
            Self::ValidateDuplicateProperty => "VEX_VALIDATE_DUPLICATE_PROPERTY",
            Self::ValidateDuplicateTrack => "VEX_VALIDATE_DUPLICATE_TRACK",
            Self::ValidateStructure => "VEX_VALIDATE_STRUCTURE",
            Self::BinaryMagic => "VEX_BINARY_MAGIC",
            Self::BinaryVersion => "VEX_BINARY_VERSION",
            Self::BinaryFlags => "VEX_BINARY_FLAGS",
            Self::BinaryTruncated => "VEX_BINARY_TRUNCATED",
            Self::BinaryChecksum => "VEX_BINARY_CHECKSUM",
            Self::BinarySection => "VEX_BINARY_SECTION",
            Self::BinaryAlignment => "VEX_BINARY_ALIGNMENT",
            Self::BinaryUtf8 => "VEX_BINARY_UTF8",
            Self::BinaryRange => "VEX_BINARY_RANGE",
            Self::BinaryTrailingBytes => "VEX_BINARY_TRAILING_BYTES",
            Self::BinaryReservedValue => "VEX_BINARY_RESERVED_VALUE",
            Self::FrameOutOfRange => "VEX_FRAME_OUT_OF_RANGE",
            Self::Io => "VEX_IO_ERROR",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Severity of a diagnostic. VEX v1 only emits errors; the field is kept for forward compatibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
}

/// A source location in a UTF-8 text input.
///
/// `offset` and `length` are byte positions, `line` and `column` are 1-based character positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Span {
    pub offset: u32,
    pub length: u32,
    pub line: u32,
    pub column: u32,
}

impl Span {
    pub fn new(offset: usize, length: usize, line: u32, column: u32) -> Self {
        Self {
            offset: clamp_u32(offset),
            length: clamp_u32(length),
            line,
            column,
        }
    }

    pub fn join(self, other: Span) -> Span {
        let start = self.offset.min(other.offset);
        let end = self
            .offset
            .saturating_add(self.length)
            .max(other.offset.saturating_add(other.length));
        Span {
            offset: start,
            length: end.saturating_sub(start),
            line: self.line,
            column: self.column,
        }
    }
}

fn clamp_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// A single structured diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: ErrorCode,
    pub severity: Severity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

impl Diagnostic {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.into(),
            hint: None,
            span: None,
        }
    }

    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    pub fn with_optional_span(mut self, span: Option<Span>) -> Self {
        self.span = span;
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(span) = self.span {
            write!(
                f,
                " (line {}, column {}, byte offset {})",
                span.line, span.column, span.offset
            )?;
        }
        if let Some(hint) = &self.hint {
            write!(f, "; hint: {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Diagnostic {}
