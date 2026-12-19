//! Match-3 board generator, hint finder and cascade simulator with expected-score estimate
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, match3};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-match3",
    version,
    about = "Match-3 board generator, hint finder and cascade simulator with expected-score estimate"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// RNG seed (results are reproducible for a given seed).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Monte Carlo playthroughs of the level.
    #[arg(long, default_value_t = 300)]
    trials: u32,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let level: match3::Level = common::load_config(&cli.input)?;
    let report = match3::analyze(&level, cli.trials, cli.seed).context("match-3 level")?;
    common::emit(&report, cli.json, match3::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
