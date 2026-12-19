//! Deck draw-odds analyzer: hypergeometric checks, resource curve, mulligan and efficiency simulation
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, deck};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-deck",
    version,
    about = "Deck draw-odds analyzer: hypergeometric checks, resource curve, mulligan and efficiency simulation"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// RNG seed (results are reproducible for a given seed).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Monte Carlo trials for mulligan / efficiency simulation.
    #[arg(long, default_value_t = 20000)]
    trials: u32,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let cfg: deck::DeckConfig = common::load_config(&cli.input)?;
    let report = deck::analyze(&cfg, cli.trials, cli.seed).context("deck analysis")?;
    common::emit(&report, cli.json, deck::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
