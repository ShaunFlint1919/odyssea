//! Library error type.

/// Errors produced by the procgen library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Malformed input data (grammar, config, file format...).
    #[error("parse error: {0}")]
    Parse(String),
    /// Input that parsed but is semantically unusable.
    #[error("invalid input: {0}")]
    Invalid(String),
    /// A generator could not satisfy its constraints.
    #[error("constraint failure: {0}")]
    Constraint(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
}

/// Library result alias.
pub type Result<T> = std::result::Result<T, Error>;
