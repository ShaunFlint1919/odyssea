//! File helpers and the shared exit-code convention.

use crate::error::{ComError, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::Path;
use std::process::ExitCode;

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| ComError::Io {
        path: path.display().to_string(),
        source,
    })
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|source| ComError::Io {
                path: dir.display().to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, text).map_err(|source| ComError::Io {
        path: path.display().to_string(),
        source,
    })
}

pub fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let s = read_text(path)?;
    toml::from_str(&s).map_err(|e| ComError::Parse {
        path: path.display().to_string(),
        msg: e.to_string(),
    })
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let s = read_text(path)?;
    serde_json::from_str(&s).map_err(|e| ComError::Parse {
        path: path.display().to_string(),
        msg: e.to_string(),
    })
}

/// Reads JSON Lines (blank lines and lines starting with `#` are skipped).
pub fn read_jsonl<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let s = read_text(path)?;
    parse_jsonl(&s, &path.display().to_string())
}

pub fn parse_jsonl<T: DeserializeOwned>(s: &str, name: &str) -> Result<Vec<T>> {
    let mut out = Vec::new();
    for (i, line) in s.lines().enumerate() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let v = serde_json::from_str(l).map_err(|e| ComError::Parse {
            path: format!("{name}:{}", i + 1),
            msg: e.to_string(),
        })?;
        out.push(v);
    }
    Ok(out)
}

pub fn to_jsonl<T: Serialize>(items: &[T]) -> String {
    let mut s = String::new();
    for it in items {
        s.push_str(&serde_json::to_string(it).expect("serializable"));
        s.push('\n');
    }
    s
}

pub fn to_json_pretty<T: Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).expect("serializable")
}

/// Shared exit convention: `Ok(true)` → 0, `Ok(false)` → 1 (check failed),
/// `Err` → 2 (usage / IO / parse error, printed to stderr).
pub fn exit_with<E: std::fmt::Display>(r: std::result::Result<bool, E>) -> ExitCode {
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Writes `text` to `out` if given, else stdout.
pub fn emit(out: Option<&Path>, text: &str) -> Result<()> {
    match out {
        Some(p) => write_text(p, text),
        None => {
            println!("{text}");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_skips_comments_and_reports_line() {
        let v: Vec<u32> = parse_jsonl("# c\n1\n\n2\n", "x").unwrap();
        assert_eq!(v, vec![1, 2]);
        let e = parse_jsonl::<u32>("1\nzz\n", "f").unwrap_err();
        assert!(e.to_string().contains("f:2"));
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_with::<String>(Ok(true)), ExitCode::SUCCESS);
        assert_eq!(exit_with::<String>(Ok(false)), ExitCode::from(1));
        assert_eq!(exit_with::<String>(Err("x".into())), ExitCode::from(2));
    }
}
