//! `track-compiler` CLI.
//!
//! Exit codes: 0 = ok, 1 = validation failed, 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use rc_core::diag::{has_errors, print_human, Diagnostic, Severity, Tally};
use rc_core::hash::hex64;
use rc_core::Track;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use track_compiler::{compile, parse_source, CompileOptions};

#[derive(Parser)]
#[command(
    name = "track-compiler",
    version,
    about = "Compile & validate track splines into binary .rctrk files"
)]
struct Cli {
    /// Emit machine-readable JSON on stdout instead of human text.
    #[arg(long, global = true)]
    json: bool,
    /// Treat warnings as errors (recommended in CI).
    #[arg(long, global = true)]
    deny_warnings: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct Tuning {
    /// Centerline sample spacing in metres.
    #[arg(long, default_value_t = 1.0)]
    spacing: f64,
    /// Spatial grid cell size in metres.
    #[arg(long, default_value_t = 8.0)]
    grid_cell: f64,
    #[arg(long, default_value_t = 3.0)]
    min_width: f64,
    #[arg(long, default_value_t = 40.0)]
    max_width: f64,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate and compile a track source to .rctrk.
    Compile {
        source: PathBuf,
        /// Output path (default: source with .rctrk extension).
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        tuning: Tuning,
    },
    /// Validate one or more track sources without writing output.
    Validate {
        #[arg(required = true)]
        sources: Vec<PathBuf>,
        #[command(flatten)]
        tuning: Tuning,
    },
    /// Print a summary of a compiled .rctrk file.
    Inspect { file: PathBuf },
}

fn opts(t: &Tuning) -> CompileOptions {
    CompileOptions {
        sample_spacing: t.spacing,
        grid_cell: t.grid_cell,
        min_width: t.min_width,
        max_width: t.max_width,
        ..CompileOptions::default()
    }
}

fn failed(diags: &[Diagnostic], deny_warnings: bool) -> bool {
    has_errors(diags) || (deny_warnings && diags.iter().any(|d| d.severity == Severity::Warning))
}

fn run_one(
    path: &Path,
    o: &CompileOptions,
    out: Option<&Path>,
    cli: &Cli,
) -> Result<(bool, serde_json::Value)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let src = match parse_source(&text) {
        Ok(s) => s,
        Err(d) => return Ok((false, report(path, &[d], None, cli))),
    };
    match compile(&src, o) {
        Err(diags) => Ok((false, report(path, &diags, None, cli))),
        Ok(res) => {
            let ok = !failed(&res.diagnostics, cli.deny_warnings);
            let mut written = None;
            if ok {
                if let Some(out) = out {
                    let bytes = res.track.to_bytes();
                    let tmp = out.with_extension("rctrk.tmp");
                    std::fs::write(&tmp, &bytes)
                        .with_context(|| format!("writing {}", tmp.display()))?;
                    std::fs::rename(&tmp, out)?;
                    written = Some((out.to_path_buf(), bytes.len()));
                }
            }
            let mut v = report(path, &res.diagnostics, Some(&res.track), cli);
            if let Some((p, len)) = written {
                if !cli.json {
                    println!(
                        "wrote {} ({len} bytes, hash {})",
                        p.display(),
                        hex64(res.track.hash)
                    );
                }
                v["output"] = serde_json::json!({ "path": p, "bytes": len });
            }
            Ok((ok, v))
        }
    }
}

fn summary(t: &Track) -> serde_json::Value {
    serde_json::json!({
        "name": t.meta.name,
        "kind": t.meta.kind,
        "laps": t.meta.laps,
        "length_m": (t.total_length.to_f64() * 10.0).round() / 10.0,
        "samples": t.samples.len(),
        "checkpoints": t.checkpoints.len(),
        "pickups": t.pickups.len(),
        "racing_line_points": t.racing_line.len(),
        "grid": format!("{}x{} cells of {} m, {} refs", t.grid.cols, t.grid.rows, t.grid.cell, t.grid.items.len()),
        "min_lap_ms": t.meta.min_lap_ms,
        "hash": hex64(t.hash),
    })
}

fn report(
    path: &Path,
    diags: &[Diagnostic],
    track: Option<&Track>,
    cli: &Cli,
) -> serde_json::Value {
    if !cli.json {
        eprintln!("== {}", path.display());
        if !diags.is_empty() {
            print_human(diags);
        }
        if let Some(t) = track {
            eprintln!(
                "   {} ({:?}): {:.1} m, {} samples, {} gates, {} pickups",
                t.meta.name,
                t.meta.kind,
                t.total_length.to_f64(),
                t.samples.len(),
                t.checkpoints.len(),
                t.pickups.len()
            );
        }
    }
    serde_json::json!({
        "source": path,
        "tally": Tally::of(diags),
        "diagnostics": diags,
        "track": track.map(summary),
    })
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> Result<bool> {
    match &cli.cmd {
        Cmd::Compile {
            source,
            out,
            tuning,
        } => {
            let out = out
                .clone()
                .unwrap_or_else(|| source.with_extension("rctrk"));
            let (ok, v) = run_one(source, &opts(tuning), Some(&out), cli)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            }
            Ok(ok)
        }
        Cmd::Validate { sources, tuning } => {
            let o = opts(tuning);
            let mut all_ok = true;
            let mut results = Vec::new();
            for s in sources {
                let (ok, v) = run_one(s, &o, None, cli)?;
                all_ok &= ok;
                results.push(v);
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&results)?);
            }
            Ok(all_ok)
        }
        Cmd::Inspect { file } => {
            let bytes =
                std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
            let t = Track::from_bytes(&bytes)
                .with_context(|| format!("decoding {}", file.display()))?;
            let mut v = summary(&t);
            v["file_bytes"] = bytes.len().into();
            println!("{}", serde_json::to_string_pretty(&v)?);
            Ok(true)
        }
    }
}
