//! vfx-cutscene-lint: validate a cutscene timeline (camera cuts, animation,
//! audio, subtitles, events, asset references).

use anyhow::Result;
use clap::Parser;
use gdt_vfx::timeline::{lint, Cutscene};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-cutscene-lint",
    version,
    about = "Lint cutscene timelines for overlaps, gaps, short cuts, A/V drift and missing assets"
)]
struct Cli {
    /// Cutscene timelines (TOML).
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    /// Override minimum cut length in frames.
    #[arg(long)]
    min_cut_frames: Option<u32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-cutscene-lint: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let mut all_pass = true;
    let mut docs = Vec::new();
    for path in &cli.files {
        let mut cs = Cutscene::load(path)?;
        anyhow::ensure!(
            cs.fps > 0.0 && cs.duration > 0.0,
            "{}: fps and duration must be > 0",
            path.display()
        );
        if let Some(m) = cli.min_cut_frames {
            cs.min_cut_frames = m;
        }
        let findings = lint(&cs);
        let errors = findings.iter().filter(|f| f.error).count();
        let warnings = findings.len() - errors;
        let pass = errors == 0 && (!cli.strict || warnings == 0);
        all_pass &= pass;
        if !cli.json {
            println!(
                "{} ({}): {errors} errors, {warnings} warnings",
                cs.name,
                path.display()
            );
            for f in &findings {
                let frame = (f.time * cs.fps).round() as i64;
                println!(
                    "  {} {:>8.3}s (f{frame:>5}) [{}] {}",
                    if f.error { "error  " } else { "warning" },
                    f.time,
                    f.rule,
                    f.message
                );
            }
            println!("  {}", if pass { "PASS" } else { "FAIL" });
        }
        docs.push(serde_json::json!({ "name": cs.name, "file": path, "errors": errors, "warnings": warnings, "findings": findings, "pass": pass }));
    }
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "timelines": docs, "pass": all_pass })
            )?
        );
    }
    Ok(if all_pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
