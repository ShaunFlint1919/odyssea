//! Tower defense wave balancer: path coverage, leak prediction, required DPS curve
use anyhow::Context;
use clap::Parser;
use gdt_genre_strategy::{common, td};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gs-td-waves",
    version,
    about = "Tower defense wave balancer: path coverage, leak prediction, required DPS curve"
)]
struct Cli {
    /// Input file (TOML or JSON).
    input: PathBuf,

    /// Emit a JSON report instead of text.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let cfg: td::TdConfig = common::load_config(&cli.input)?;
    let report = td::analyze(&cfg).context("tower defense waves")?;
    common::emit(&report, cli.json, td::render);
    Ok(report.pass)
}

fn main() -> ExitCode {
    common::finish(run(Cli::parse()))
}
