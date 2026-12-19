//! Small helpers shared by the command-line binaries.

use crate::diag::{Diagnostic, Severity};
use serde::Serialize;

pub const EXIT_OK: i32 = 0;
pub const EXIT_CHECK: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// Read a file, mapping failures to a readable message.
pub fn read(path: &std::path::Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))
}

/// Write a file, creating parent directories.
pub fn write(path: &std::path::Path, data: &[u8]) -> anyhow::Result<()> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    std::fs::write(path, data).map_err(|e| anyhow::anyhow!("cannot write {}: {e}", path.display()))
}

/// Print diagnostics either as text lines (stderr) or as JSON (stdout).
pub fn print_diags(diags: &[Diagnostic], json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(diags).unwrap_or_default()
        );
    } else {
        for d in diags {
            eprintln!("{d}");
        }
    }
}

/// Exit code for a diagnostic set: 1 if any error (or warning when `strict`).
pub fn diag_exit(diags: &[Diagnostic], strict: bool) -> i32 {
    let bad = diags
        .iter()
        .any(|d| d.severity == Severity::Error || (strict && d.severity == Severity::Warning));
    if bad {
        EXIT_CHECK
    } else {
        EXIT_OK
    }
}

/// Print a serialisable report as pretty JSON.
pub fn print_json<T: Serialize>(v: &T) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

/// Run `f`; on error print it and exit with the usage/IO code.
pub fn run_main(f: impl FnOnce() -> anyhow::Result<i32>) -> ! {
    let code = match f() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            EXIT_USAGE
        }
    };
    std::process::exit(code)
}
