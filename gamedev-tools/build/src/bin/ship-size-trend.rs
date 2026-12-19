//! ship-size-trend: build-size history tracking and regression detection.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use gdt_build::common::{atomic_write, exit_for, run_main, to_json_pretty, EXIT_OK};
use gdt_build::sizetrend::{append, check, load, render_markdown, render_text, Entry};

/// Track build sizes over time: append entries, detect regressions against
/// a rolling median and step changes, render sparklines and Markdown.
#[derive(Parser)]
#[command(name = "ship-size-trend", version)]
struct Cli {
    /// History file (JSON lines).
    #[arg(long, global = true, default_value = "size-history.jsonl")]
    history: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Append a build entry.
    Add {
        /// Build identifier (unique).
        #[arg(long)]
        build: String,
        /// Total size in bytes (defaults to the sum of components).
        #[arg(long)]
        total: Option<u64>,
        /// Component size, name=bytes. Repeatable.
        #[arg(long = "component")]
        components: Vec<String>,
        #[arg(long, default_value = "")]
        date: String,
    },
    /// Check the latest build for regressions.
    Check {
        /// Rolling-median window (number of previous builds).
        #[arg(long, default_value_t = 5)]
        window: usize,
        /// Regression threshold in percent.
        #[arg(long, default_value_t = 5.0)]
        threshold: f64,
        /// Absolute budget for the total size in bytes.
        #[arg(long)]
        budget: Option<u64>,
        /// Also write a Markdown report here.
        #[arg(long)]
        md: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        match cli.cmd {
            Cmd::Add {
                build,
                total,
                components,
                date,
            } => {
                let mut comps = BTreeMap::new();
                for c in &components {
                    let (k, v) = c.split_once('=').context("component must be name=bytes")?;
                    comps.insert(
                        k.trim().to_string(),
                        v.trim().parse::<u64>().context("component size")?,
                    );
                }
                let total = match total {
                    Some(t) => t,
                    None if !comps.is_empty() => comps.values().sum(),
                    None => bail!("--total or at least one --component is required"),
                };
                let n = append(
                    &cli.history,
                    Entry {
                        build: build.clone(),
                        date,
                        total,
                        components: comps,
                    },
                )?;
                println!("added {build} ({total} bytes); history has {n} build(s)");
                Ok(EXIT_OK)
            }
            Cmd::Check {
                window,
                threshold,
                budget,
                md,
                json,
            } => {
                let hist = load(&cli.history)?;
                if hist.is_empty() {
                    bail!("history {} is empty", cli.history.display());
                }
                let rep = check(&hist, window, threshold, budget);
                if let Some(p) = &md {
                    atomic_write(p, render_markdown(&hist, &rep, 20).as_bytes())?;
                }
                if json {
                    println!("{}", to_json_pretty(&rep));
                } else {
                    print!("{}", render_text(&rep));
                }
                Ok(exit_for(rep.passed))
            }
        }
    })
}
