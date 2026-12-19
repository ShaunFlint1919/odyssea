//! Library error type.

use thiserror::Error;

/// Errors produced by the shared library. Binaries wrap these in `anyhow`.
#[derive(Debug, Error)]
pub enum ComError {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot parse {path}: {msg}")]
    Parse { path: String, msg: String },
    #[error("invalid configuration: {0}")]
    Config(String),
}

/// Convenience alias.
pub type Result<T> = std::result::Result<T, ComError>;
