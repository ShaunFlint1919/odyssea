//! Idle/incremental progression analyzer: greedy buyer, milestone times, walls, blowouts, prestige
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, idle};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-idle",
    version,
    about = "Idle/incremental progression analyzer: greedy buyer, milestone times, walls, blowouts, prestige"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,

    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let cfg: idle::IdleConfig = common::load_config(&cli.input)?;
    let report = idle::analyze(&cfg).context("idle progression")?;
    common::emit(&report, cli.json, idle::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
