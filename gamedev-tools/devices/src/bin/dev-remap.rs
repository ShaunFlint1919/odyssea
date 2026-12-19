//! dev-remap: controller remapping validator and glyph-table exporter.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::io::load_toml;
use gdt_devices::remap::{self, Config, Finding, GlyphRow, Severity};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-remap",
    version,
    about = "Controller remapping validator: conflicts, unmapped actions, one-handed coverage, glyph tables"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Csv,
    Markdown,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate bindings across xbox / playstation / switch / keyboard and presets.
    Check {
        #[arg(short, long)]
        config: PathBuf,
        /// Treat warnings as failures.
        #[arg(long)]
        strict: bool,
    },
    /// Export the action → glyph table.
    Glyphs {
        #[arg(short, long)]
        config: PathBuf,
        #[arg(long, value_enum, default_value = "markdown")]
        format: Format,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Serialize)]
struct CheckOut {
    errors: usize,
    warnings: usize,
    findings: Vec<Finding>,
    preset_coverage: Vec<(String, f64)>,
    pass: bool,
}

fn table(rows: &[GlyphRow], f: Format) -> String {
    let mut s = String::new();
    match f {
        Format::Csv => {
            s.push_str("action,xbox,playstation,switch,keyboard\n");
            for r in rows {
                let _ = writeln!(
                    s,
                    "{},{},{},{},{}",
                    r.action, r.xbox, r.playstation, r.switch, r.keyboard
                );
            }
        }
        Format::Markdown => {
            s.push_str(
                "| action | xbox | playstation | switch | keyboard |\n|---|---|---|---|---|\n",
            );
            for r in rows {
                let _ = writeln!(
                    s,
                    "| {} | {} | {} | {} | {} |",
                    r.action, r.xbox, r.playstation, r.switch, r.keyboard
                );
            }
        }
    }
    s
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Check { config, strict } => {
            let cfg: Config =
                load_toml(&config).with_context(|| format!("loading {}", config.display()))?;
            let findings = remap::check(&cfg);
            let errors = findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .count();
            let warnings = findings.len() - errors;
            let preset_coverage = cfg
                .presets
                .iter()
                .map(|p| (p.name.clone(), remap::preset_coverage(&cfg, p)))
                .collect();
            let out = CheckOut {
                errors,
                warnings,
                findings,
                preset_coverage,
                pass: errors == 0 && (!strict || warnings == 0),
            };
            emit(cli.json, &out, || {
                let mut s = format!(
                    "{} actions, {} presets\n",
                    cfg.actions.len(),
                    cfg.presets.len()
                );
                for f in &out.findings {
                    let sev = if f.severity == Severity::Error {
                        "E"
                    } else {
                        "W"
                    };
                    let _ = writeln!(s, "  [{sev}] {:<18} {:<16} {}", f.scope, f.code, f.detail);
                }
                for (n, c) in &out.preset_coverage {
                    let _ = writeln!(
                        s,
                        "  one-handed preset '{n}' covers {:.0}% of required gameplay actions",
                        c * 100.0
                    );
                }
                let _ = writeln!(
                    s,
                    "errors {errors}, warnings {warnings}: {}",
                    verdict(out.pass)
                );
                s
            })?;
            Ok(out.pass)
        }
        Cmd::Glyphs {
            config,
            format,
            out,
        } => {
            let cfg: Config = load_toml(&config)?;
            let rows = remap::glyph_table(&cfg);
            let text = table(&rows, format);
            emit(cli.json, &rows, || text.clone())?;
            write_optional(out.as_deref(), &text)?;
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
