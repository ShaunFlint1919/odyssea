//! Library error type and small I/O helpers.

use serde::de::DeserializeOwned;
use std::path::Path;

/// Errors produced by the VFX library.
#[derive(Debug, thiserror::Error)]
pub enum VfxError {
    /// File system failure.
    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// A definition file failed to parse.
    #[error("parse error in {path}: {msg}")]
    Parse { path: String, msg: String },
    /// A definition parsed but is semantically invalid.
    #[error("invalid definition: {0}")]
    Invalid(String),
    /// Image decode/encode failure.
    #[error("image error: {0}")]
    Image(String),
}

/// Library result alias.
pub type Result<T> = std::result::Result<T, VfxError>;

/// Read a whole UTF-8 file.
pub fn read_to_string(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| VfxError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Read and deserialize a TOML file.
pub fn load_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_to_string(path)?;
    toml::from_str(&text).map_err(|e| VfxError::Parse {
        path: path.display().to_string(),
        msg: e.to_string(),
    })
}

/// Write bytes to `path`, creating parent directories as needed.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| VfxError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, bytes).map_err(|source| VfxError::Io {
        path: path.display().to_string(),
        source,
    })
}
