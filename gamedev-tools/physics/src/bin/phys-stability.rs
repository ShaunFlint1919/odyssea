use anyhow::Result;
use clap::Parser;
use gdt_physics::common::{exit_with, load_config, print_diagnostics};
use gdt_physics::stability::{analyze, Limits, Scene};
use std::path::PathBuf;

/// Analyzes a scene for solver-instability risks: timestep and iteration
/// budget, tiny/huge/thin bodies, far-from-origin coordinates, fast movers,
/// joint mass ratios and stack heights. Exit 1 on errors (or warnings with --strict).
#[derive(Parser)]
#[command(name = "phys-stability", version)]
struct Cli {
    /// Scene description (.json or .toml)
    input: PathBuf,
    /// Joint mass ratio that triggers a warning
    #[arg(long, default_value_t = 10.0)]
    mass_ratio_warn: f64,
    /// Joint mass ratio that triggers an error
    #[arg(long, default_value_t = 100.0)]
    mass_ratio_error: f64,
    /// Smallest comfortable extent (m)
    #[arg(long, default_value_t = 0.01)]
    min_size: f64,
    /// Largest comfortable extent (m)
    #[arg(long, default_value_t = 100.0)]
    max_size: f64,
    /// Distance from origin where precision warnings start (m)
    #[arg(long, default_value_t = 5000.0)]
    max_coord: f64,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    anyhow::ensure!(
        cli.min_size > 0.0 && cli.max_size > cli.min_size && cli.max_coord > 0.0,
        "invalid limits"
    );
    let scene: Scene = load_config(&cli.input)?;
    let limits = Limits {
        mass_ratio_warn: cli.mass_ratio_warn,
        mass_ratio_error: cli.mass_ratio_error,
        min_size: cli.min_size,
        max_size: cli.max_size,
        max_coord: cli.max_coord,
    };
    let diags = analyze(&scene, &limits);
    let s = &scene.solver;
    let title = format!(
        "{}: {} bodies, {} joints, {} stacks; dt {:.4}s x {} substeps, {} vel / {} pos iterations",
        cli.input.display(),
        scene.bodies.len(),
        scene.joints.len(),
        scene.stacks.len(),
        s.dt,
        s.substeps,
        s.velocity_iterations,
        s.position_iterations
    );
    Ok(print_diagnostics(
        &title,
        &diags,
        serde_json::Value::Null,
        cli.json,
        cli.strict,
    ))
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
