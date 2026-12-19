//! Exit-code convention and output helpers shared by every `be-*` binary.
//!
//! 0 = ok, 1 = check failure, 2 = usage / IO / parse error.

use serde::Serialize;
use std::path::Path;
use std::process::ExitCode;

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAIL: u8 = 1;
pub const EXIT_ERROR: u8 = 2;

/// Run a tool body. `Ok(true)` → 0, `Ok(false)` → 1, `Err` → 2.
pub fn run(body: impl FnOnce() -> anyhow::Result<bool>) -> ExitCode {
    match body() {
        Ok(true) => ExitCode::from(EXIT_OK),
        Ok(false) => ExitCode::from(EXIT_FAIL),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Print `value` as pretty JSON when `json` is set, otherwise the text report.
pub fn emit<T: Serialize>(
    json: bool,
    value: &T,
    text: impl FnOnce() -> String,
) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        print!("{}", text());
    }
    Ok(())
}

/// Write to a file, creating parent directories.
pub fn write_file(path: &Path, content: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(path, content)
        .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", path.display()))
}

/// "PASS"/"FAIL" label.
pub fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}
