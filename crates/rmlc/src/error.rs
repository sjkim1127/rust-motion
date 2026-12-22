//! Error type for the RMLC codec and container.

use thiserror::Error;

/// Errors returned by RMLC encoding, decoding and container I/O.
#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported RMLC version {0}")]
    UnsupportedVersion(u16),
    #[error("invalid RMLC header: {0}")]
    InvalidHeader(&'static str),
    #[error("malformed RMLC stream: {0}")]
    Malformed(&'static str),
    #[error("RMLC frame error: {0}")]
    Frame(String),
}

/// Result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
