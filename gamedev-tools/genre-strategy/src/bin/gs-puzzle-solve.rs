//! Block-pushing puzzle solver: optimal moves, difficulty, unsolvable levels.
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, puzzle};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-puzzle-solve",
    version,
    about = "Block-pushing puzzle solver: optimal moves, difficulty, unsolvable levels"
)]
struct Cli {
    /// ASCII level file (levels separated by blank lines, `; name` headers).
    input: PathBuf,
    /// Give up on a level after this many explored states.
    #[arg(long, default_value_t = 2_000_000)]
    max_states: usize,
    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let text = common::read_text(&cli.input)?;
    let levels = puzzle::parse_levels(&text).context("parsing levels")?;
    anyhow::ensure!(
        !levels.is_empty(),
        "no levels found in {}",
        cli.input.display()
    );
    let sols: Vec<puzzle::Solution> = levels
        .iter()
        .map(|l| puzzle::solve(l, cli.max_states))
        .collect();
    let pass = sols.iter().all(|s| s.status == "solved");
    common::emit(&sols, cli.json, |s| puzzle::render(s));
    Ok(pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
