//! File helpers: text, TOML and a tiny CSV table reader.

use crate::error::{DevError, Result};
use serde::de::DeserializeOwned;
use std::path::Path;

/// Read a whole file as UTF-8 text.
pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| DevError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Write text to a file, creating parent directories.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| DevError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, text).map_err(|source| DevError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Parse TOML text into `T`.
pub fn parse_toml<T: DeserializeOwned>(text: &str, context: &str) -> Result<T> {
    toml::from_str(text).map_err(|e| DevError::Parse {
        context: context.to_string(),
        msg: e.to_string(),
    })
}

/// Load and parse a TOML file.
pub fn load_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_text(path)?;
    parse_toml(&text, &path.display().to_string())
}

/// A header + rows CSV table (no quoting; `#` lines are comments).
///
/// Fields are stored as byte ranges into one owned copy of the text, so
/// parsing allocates per table rather than per field.
#[derive(Debug, Clone)]
pub struct Table {
    pub headers: Vec<String>,
    text: String,
    /// Row-major `(start, end)` byte ranges into `text`, `headers.len()` per row.
    fields: Vec<(usize, usize)>,
    pub source: String,
}

impl Table {
    /// Parse CSV text.
    pub fn parse(text: &str, source: &str) -> Result<Table> {
        Table::parse_owned(text.to_string(), source)
    }

    fn parse_owned(text: String, source: &str) -> Result<Table> {
        let base = text.as_ptr() as usize;
        let span = |f: &str| {
            let start = f.as_ptr() as usize - base;
            (start, start + f.len())
        };
        let mut lines = text.lines().enumerate().filter(|(_, l)| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        });
        let (_, header) = lines.next().ok_or_else(|| DevError::Parse {
            context: source.to_string(),
            msg: "empty CSV".into(),
        })?;
        let headers: Vec<String> = header.split(',').map(|s| s.trim().to_string()).collect();
        let width = headers.len();
        let mut fields = Vec::new();
        for (i, line) in lines {
            let before = fields.len();
            fields.extend(line.split(',').map(|f| span(f.trim())));
            let found = fields.len() - before;
            if found != width {
                return Err(DevError::Parse {
                    context: format!("{source}:{}", i + 1),
                    msg: format!("expected {} fields, found {}", width, found),
                });
            }
        }
        Ok(Table {
            headers,
            text,
            fields,
            source: source.to_string(),
        })
    }

    /// Load a CSV file.
    pub fn load(path: &Path) -> Result<Table> {
        let text = read_text(path)?;
        Table::parse_owned(text, &path.display().to_string())
    }

    /// Number of data rows.
    pub fn len(&self) -> usize {
        self.fields.len() / self.headers.len().max(1)
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Field `c` of every row, in row order.
    fn column(&self, c: usize) -> impl Iterator<Item = &str> + '_ {
        self.fields
            .iter()
            .skip(c)
            .step_by(self.headers.len().max(1))
            .map(|&(a, b)| &self.text[a..b])
    }

    /// Column index by name.
    pub fn col(&self, name: &str) -> Result<usize> {
        self.headers
            .iter()
            .position(|h| h == name)
            .ok_or_else(|| DevError::Parse {
                context: self.source.clone(),
                msg: format!("missing column '{name}' (have: {})", self.headers.join(",")),
            })
    }

    /// Parse a column as f64.
    pub fn f64_col(&self, name: &str) -> Result<Vec<f64>> {
        let c = self.col(name)?;
        self.column(c)
            .enumerate()
            .map(|(i, f)| {
                f.parse::<f64>().map_err(|e| DevError::Parse {
                    context: format!("{} row {}", self.source, i + 1),
                    msg: format!("column '{name}': {e}"),
                })
            })
            .collect()
    }

    /// Borrow a column as strings.
    pub fn str_col(&self, name: &str) -> Result<Vec<&str>> {
        let c = self.col(name)?;
        Ok(self.column(c).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csv_with_comments() {
        let t = Table::parse("# c\na,b\n1,2\n\n3,4\n", "t").unwrap();
        assert_eq!(t.f64_col("b").unwrap(), vec![2.0, 4.0]);
        assert!(t.col("z").is_err());
    }

    #[test]
    fn rejects_ragged_rows() {
        assert!(Table::parse("a,b\n1\n", "t").is_err());
    }
}
