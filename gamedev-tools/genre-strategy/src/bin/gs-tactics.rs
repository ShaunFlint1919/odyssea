//! Turn-based tactics Monte Carlo: win-rate matrix between unit compositions
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, tactics};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-tactics",
    version,
    about = "Turn-based tactics Monte Carlo: win-rate matrix between unit compositions"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// RNG seed (results are reproducible for a given seed).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Battles per pair of teams.
    #[arg(long, default_value_t = 400)]
    battles: u32,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let cfg: tactics::TacticsConfig = common::load_config(&cli.input)?;
    let report = tactics::analyze(&cfg, cli.battles, cli.seed).context("tactics simulation")?;
    common::emit(&report, cli.json, tactics::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
