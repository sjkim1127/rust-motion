use rust_motion_bitstream::BitError;

/// Errors produced by the decoder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The bitstream ended early or contained an invalid Exp-Golomb code.
    #[error("bitstream error: {0}")]
    Bitstream(#[from] BitError),
    /// A syntax element had a value outside its legal range.
    #[error("invalid bitstream: {0}")]
    Invalid(String),
    /// A valid feature this decoder does not implement (yet).
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A slice referenced a parameter set that has not been received.
    #[error("missing parameter set: {0}")]
    MissingParameterSet(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}

pub(crate) fn unsupported<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(msg.into()))
}

/// `ensure!(cond, "message")` returns `Error::Invalid` when `cond` is false.
macro_rules! ensure {
    ($cond:expr, $($arg:tt)+) => {
        if !$cond {
            return Err($crate::error::Error::Invalid(format!($($arg)+)));
        }
    };
}
pub(crate) use ensure;

/// `value + offset` for a syntax element coded with an offset (`*_minus1`, `*_minus8`,
/// `log2_diff_*`, ...). A corrupt stream can code values up to `u32::MAX`, so the sum is checked:
/// overflowing would panic in debug builds and wrap to an in-range value in release builds.
pub(crate) fn plus(value: u32, offset: u32, name: &str) -> Result<u32> {
    value
        .checked_add(offset)
        .ok_or_else(|| Error::Invalid(format!("{name} out of range")))
}

/// Signed version of [`plus`], for `se(v)` elements such as `init_qp_minus26`.
pub(crate) fn plus_i32(value: i32, offset: i32, name: &str) -> Result<i32> {
    value
        .checked_add(offset)
        .ok_or_else(|| Error::Invalid(format!("{name} out of range")))
}

/// [`plus`] narrowed to `i32`, for picture order count deltas.
pub(crate) fn plus_as_i32(value: u32, offset: u32, name: &str) -> Result<i32> {
    i32::try_from(plus(value, offset, name)?)
        .map_err(|_| Error::Invalid(format!("{name} out of range")))
}
