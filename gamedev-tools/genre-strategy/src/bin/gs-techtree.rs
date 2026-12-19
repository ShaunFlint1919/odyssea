//! 4X tech tree validator: cycles, unreachable techs, era gating, unlocks, cost growth, critical path
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, techtree};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-techtree",
    version,
    about = "4X tech tree validator: cycles, unreachable techs, era gating, unlocks, cost growth, critical path"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,

    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let tree: techtree::TechTree = common::load_config(&cli.input)?;
    let report = techtree::analyze(&tree).context("tech tree")?;
    common::emit(&report, cli.json, techtree::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
