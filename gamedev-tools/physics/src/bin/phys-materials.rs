use anyhow::Result;
use clap::Parser;
use gdt_physics::common::{exit_with, load_config, print_diagnostics};
use gdt_physics::materials::{validate, MaterialFile};
use std::path::PathBuf;

/// Validates a physics material matrix (TOML/JSON): friction/restitution
/// ranges, combine modes, unknown/duplicate/asymmetric pair overrides and
/// missing pairs. Exit 1 on any error (or warning with --strict).
#[derive(Parser)]
#[command(name = "phys-materials", version)]
struct Cli {
    /// Material file (.toml or .json)
    input: PathBuf,
    /// Friction above this is reported as a warning
    #[arg(long, default_value_t = 1.5)]
    max_friction: f64,
    /// Print the effective friction/restitution matrix
    #[arg(long)]
    matrix: bool,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let file: MaterialFile = load_config(&cli.input)?;
    let report = validate(&file, cli.max_friction);
    if cli.matrix && !cli.json {
        println!(
            "{:<14} {:<14} {:>9} {:>12}  source",
            "a", "b", "friction", "restitution"
        );
        for e in &report.matrix {
            println!(
                "{:<14} {:<14} {:>9.3} {:>12.3}  {}",
                e.a,
                e.b,
                e.friction,
                e.restitution,
                if e.overridden { "override" } else { "combine" }
            );
        }
    }
    let title = format!(
        "{}: {} materials, {} pair overrides",
        cli.input.display(),
        file.materials.len(),
        file.pairs.len()
    );
    Ok(print_diagnostics(
        &title,
        &report.diagnostics,
        serde_json::to_value(&report.matrix)?,
        cli.json,
        cli.strict,
    ))
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
