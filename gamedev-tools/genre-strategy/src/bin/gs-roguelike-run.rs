//! Roguelike run simulator: win rate, death-floor histogram and overpowered-item detection
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, roguelike};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-roguelike-run",
    version,
    about = "Roguelike run simulator: win rate, death-floor histogram and overpowered-item detection"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// RNG seed (results are reproducible for a given seed).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Number of simulated runs.
    #[arg(long, default_value_t = 20000)]
    runs: u32,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let cfg: roguelike::RunConfig = common::load_config(&cli.input)?;
    let report = roguelike::analyze(&cfg, cli.runs, cli.seed).context("roguelike runs")?;
    common::emit(&report, cli.json, roguelike::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
