use anyhow::Result;
use clap::Parser;
use gdt_audio::common::read_toml;
use gdt_audio::vo_check::{self, Severity, VoManifest};
use std::path::PathBuf;
use std::process::ExitCode;

/// Validate a voice-over manifest against recordings laid out as <root>/<lang>/<line_id>.wav.
///
/// Checks missing/extra files, missing subtitles, unknown languages, duplicate ids, duration
/// limits, subtitle reading speed, translation length ratio, sample rate, silence and clipping.
/// Exits 1 when any error is found (or any warning with --strict).
#[derive(Parser, Debug)]
#[command(name = "aud-vo-check", version)]
struct Cli {
    manifest: PathBuf,
    /// Root folder containing one sub-folder per language (default: manifest folder).
    #[arg(long)]
    root: Option<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let m: VoManifest = read_toml(&cli.manifest)?;
    let root = cli.root.clone().unwrap_or_else(|| {
        cli.manifest
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
    });
    let found = vo_check::scan(&root, &m.languages)?;
    let issues = vo_check::check(&m, &found);
    let errors = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count();
    let warnings = issues.len() - errors;
    let ok = errors == 0 && (!cli.strict || warnings == 0);
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": ok, "lines": m.lines.len(), "languages": m.languages,
                "errors": errors, "warnings": warnings, "issues": issues,
            }))?
        );
    } else {
        for i in &issues {
            let sev = match i.severity {
                Severity::Error => "ERROR",
                Severity::Warning => "warn ",
            };
            println!(
                "{sev} [{:<14}] {:<24} {:<4} {}",
                i.code, i.line, i.language, i.message
            );
        }
        println!(
            "{} lines x {} languages: {errors} error(s), {warnings} warning(s) -> {}",
            m.lines.len(),
            m.languages.len(),
            if ok { "OK" } else { "FAIL" }
        );
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
