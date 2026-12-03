//! Typed errors for scene documents. Each variant has a stable [`DocumentError::code`].

use thiserror::Error;

/// Why a document could not be validated or resolved. Nothing is ever replaced by a default.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum DocumentError {
    /// The JSON did not match the document schema.
    #[error("invalid document: {0}")]
    Parse(String),
    /// The document `version` is not one this build understands.
    #[error("unsupported document version {found}; this build reads version {supported}")]
    UnsupportedVersion { found: u32, supported: u32 },
    /// A field holds a value outside its allowed range.
    #[error("invalid '{field}': {reason}")]
    InvalidValue { field: String, reason: String },
    /// Two nodes share an `id`, or an `id` is empty.
    #[error("invalid node id '{id}': {reason}")]
    InvalidId { id: String, reason: String },
    /// A relation or camera target names a node that does not exist.
    #[error("'{referrer}' refers to node '{missing}', which does not exist")]
    MissingId { referrer: String, missing: String },
    /// Placement relations form a cycle, so no node in it can be placed first.
    #[error("placement relations form a cycle: {}", .cycle.join(" -> "))]
    RelationCycle { cycle: Vec<String> },
    /// A relation targets a node whose bounds are empty, so there is nothing to place against.
    #[error("node '{id}' has empty bounds, so nothing can be placed against or framed by it")]
    EmptyBounds { id: String },
    /// A node sets both an explicit `position` and a `place` relation.
    #[error("node '{id}' sets both 'position' and 'place'; remove one of them")]
    ConflictingPlacement { id: String },
    /// A referenced asset file could not be read or decoded.
    #[error("node '{id}': cannot load asset '{path}': {reason}")]
    Asset {
        id: String,
        path: String,
        reason: String,
    },
}

impl DocumentError {
    /// A stable machine-readable code, e.g. `missing_id` or `relation_cycle`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Parse(_) => "parse",
            Self::UnsupportedVersion { .. } => "unsupported_version",
            Self::InvalidValue { .. } => "invalid_value",
            Self::InvalidId { .. } => "invalid_id",
            Self::MissingId { .. } => "missing_id",
            Self::RelationCycle { .. } => "relation_cycle",
            Self::EmptyBounds { .. } => "empty_bounds",
            Self::ConflictingPlacement { .. } => "conflicting_placement",
            Self::Asset { .. } => "asset",
        }
    }

    pub(crate) fn invalid(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidValue {
            field: field.into(),
            reason: reason.into(),
        }
    }
}

/// A patch that was rejected; the document is left unchanged.
#[derive(Debug, Clone, PartialEq, Error)]
pub struct PatchError {
    /// Zero-based index of the operation that failed, or `None` when every operation applied but
    /// the patched document did not resolve (for example a node placed against a removed one).
    pub op_index: Option<usize>,
    pub error: DocumentError,
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.op_index {
            Some(index) => write!(f, "operation {index} rejected: {}", self.error),
            None => write!(f, "the patched document does not resolve: {}", self.error),
        }
    }
}
