use anyhow::Result;
use clap::Parser;
use gdt_physics::common::{exit_with, load_config, print_diagnostics};
use gdt_physics::ragdoll::{validate, Ragdoll};
use std::path::PathBuf;

/// Validates ragdoll / joint configs: masses, inertia sanity (positive,
/// triangle inequality, shape estimate), joint limits, mass ratios across
/// joints, tree topology and collision-pair filters. Exit 1 on errors.
#[derive(Parser)]
#[command(name = "phys-ragdoll", version)]
struct Cli {
    /// Ragdoll description (.json or .toml)
    input: PathBuf,
    /// Maximum mass ratio allowed between jointed bodies (N:1)
    #[arg(long, default_value_t = 10.0)]
    max_mass_ratio: f64,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    anyhow::ensure!(cli.max_mass_ratio >= 1.0, "--max-mass-ratio must be >= 1");
    let doll: Ragdoll = load_config(&cli.input)?;
    let (diags, summary) = validate(&doll, cli.max_mass_ratio);
    let title = format!(
        "{}: {} bodies, {} joints, total mass {:.2} kg, root {}, depth {}, worst joint mass ratio {:.1}:1",
        cli.input.display(),
        doll.bodies.len(),
        doll.joints.len(),
        summary.total_mass,
        summary.root.as_deref().unwrap_or("-"),
        summary.depth,
        summary.max_joint_mass_ratio
    );
    Ok(print_diagnostics(
        &title,
        &diags,
        serde_json::to_value(&summary)?,
        cli.json,
        cli.strict,
    ))
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
