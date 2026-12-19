//! `bundle-budget` CLI — CI gate for build artifact sizes.
//!
//! Exit codes: 0 = within budget, 1 = hard limit exceeded (or soft with
//! `--strict`), 2 = usage/IO/config error.

use anyhow::{Context, Result};
use bundle_budget::{render_markdown, render_text, run, Baseline, BudgetConfig, Level};
use clap::{Parser, ValueEnum};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "bundle-budget",
    version,
    about = "Check build artifacts against size budgets"
)]
struct Cli {
    /// Budget config (TOML).
    #[arg(short, long)]
    config: PathBuf,
    /// Artifact root directory to scan.
    #[arg(short, long)]
    root: PathBuf,
    /// Baseline JSON (e.g. from the main branch) for deltas.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Write the current sizes as a new baseline.
    #[arg(long)]
    write_baseline: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
    /// Also write the Markdown report here (for PR comments / job summaries).
    #[arg(long)]
    markdown_out: Option<PathBuf>,
    /// Fail on soft-limit violations too.
    #[arg(long)]
    strict: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
    Markdown,
}

fn main() -> ExitCode {
    match go() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn go() -> Result<bool> {
    let cli = Cli::parse();
    let text = std::fs::read_to_string(&cli.config)
        .with_context(|| format!("reading {}", cli.config.display()))?;
    let cfg: BudgetConfig =
        toml::from_str(&text).with_context(|| format!("parsing {}", cli.config.display()))?;
    let baseline: Option<Baseline> = match &cli.baseline {
        Some(p) if p.exists() => Some(
            serde_json::from_str(&std::fs::read_to_string(p)?)
                .with_context(|| format!("parsing {}", p.display()))?,
        ),
        Some(p) => {
            eprintln!(
                "note: baseline {} not found; reporting without deltas",
                p.display()
            );
            None
        }
        None => None,
    };
    let (report, next) = run(&cfg, &cli.root, baseline.as_ref())?;
    match cli.format {
        Format::Text => print!("{}", render_text(&report)),
        Format::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        Format::Markdown => print!("{}", render_markdown(&report)),
    }
    if let Some(p) = &cli.markdown_out {
        std::fs::write(p, render_markdown(&report))?;
    }
    if let Some(p) = &cli.write_baseline {
        std::fs::write(p, serde_json::to_string_pretty(&next)?)?;
        eprintln!("wrote baseline {}", p.display());
    }
    Ok(match report.level {
        Level::Ok => true,
        Level::Soft => !cli.strict,
        Level::Hard => false,
    })
}
