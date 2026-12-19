//! Library error type.

use thiserror::Error;

/// Errors produced by the gdt-devices library.
#[derive(Debug, Error)]
pub enum DevError {
    /// Filesystem failure.
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// Malformed input file (CSV, TOML).
    #[error("parse error in {context}: {msg}")]
    Parse { context: String, msg: String },
    /// Semantically invalid configuration or parameters.
    #[error("invalid input: {0}")]
    Invalid(String),
    /// JSON serialisation failure.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// TOML serialisation failure.
    #[error("toml serialisation error: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

/// Library result alias.
pub type Result<T> = std::result::Result<T, DevError>;

/// Shorthand for an [`DevError::Invalid`] error.
pub fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(DevError::Invalid(msg.into()))
}
