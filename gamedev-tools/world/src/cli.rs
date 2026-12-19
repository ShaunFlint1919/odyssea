//! Tiny helpers shared by the binaries: exit-code mapping and output.

use std::process::ExitCode;

/// Map a tool result onto the suite's exit-code convention:
/// `Ok(true)` → 0, `Ok(false)` (check failed) → 1, `Err` (usage/IO/parse) → 2.
pub fn finish(result: anyhow::Result<bool>) -> ExitCode {
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Pretty-print a serialisable value as JSON to stdout.
pub fn print_json<T: serde::Serialize>(v: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
