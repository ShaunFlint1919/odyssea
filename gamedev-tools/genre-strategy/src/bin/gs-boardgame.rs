//! Grid board-game rules engine with minimax self-play: first-player advantage and draw rate
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{boardgame, common};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-boardgame",
    version,
    about = "Grid board-game rules engine with minimax self-play: first-player advantage and draw rate"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,
    /// RNG seed (results are reproducible for a given seed).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Override the number of self-play games.
    #[arg(long)]
    games: Option<u32>,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let def: boardgame::GameDef = common::load_config(&cli.input)?;
    let report = boardgame::analyze(&def, cli.seed, cli.games).context("board game")?;
    common::emit(&report, cli.json, boardgame::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
