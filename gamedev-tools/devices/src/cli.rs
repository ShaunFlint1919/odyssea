//! Shared CLI plumbing: exit codes and output helpers.

use crate::error::Result;
use serde::Serialize;
use std::fmt::Display;
use std::path::Path;
use std::process::ExitCode;

/// Map a tool outcome to the standard exit codes:
/// `Ok(true)` → 0, `Ok(false)` (check failure) → 1, `Err` (usage/IO) → 2.
pub fn exit_with<E: Display>(r: std::result::Result<bool, E>) -> ExitCode {
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Print `value` as pretty JSON when `json` is set, otherwise the text report.
pub fn emit<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        print!("{}", text());
    }
    Ok(())
}

/// Write an optional output file and note it on stderr.
pub fn write_optional(path: Option<&Path>, text: &str) -> Result<()> {
    if let Some(p) = path {
        crate::io::write_text(p, text)?;
        eprintln!("wrote {}", p.display());
    }
    Ok(())
}

/// "PASS" / "FAIL".
pub fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}
