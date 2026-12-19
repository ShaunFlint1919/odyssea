//! Card cost-vs-power regression: keyword values and over/under-costed cards
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{card_balance, common};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-card-balance",
    version,
    about = "Card cost-vs-power regression: keyword values and over/under-costed cards"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// Override the residual tolerance from the file.
    #[arg(long)]
    tolerance: Option<f64>,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut set: card_balance::CardSet = common::load_config(&cli.input)?;
    if let Some(t) = cli.tolerance {
        set.tolerance = t;
    }
    let report = card_balance::analyze(&set).context("card regression")?;
    common::emit(&report, cli.json, card_balance::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
