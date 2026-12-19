use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_physics::common::{exit_with, load_config, read_file, PhysError};
use gdt_physics::sim2d::{parse_log, run as simulate, SceneDef, World};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Deterministic 2D rigid-body simulation with a state-hash log, and a desync
/// checker that re-runs a scene and compares hashes (exit 1 on first mismatch).
#[derive(Parser)]
#[command(name = "phys-sim2d", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Simulate a scene and write the state-hash log
    Run {
        scene: PathBuf,
        #[arg(long, default_value_t = 600)]
        steps: u64,
        /// Record a hash every N steps
        #[arg(long, default_value_t = 10)]
        every: u64,
        /// Hash log output path
        #[arg(long)]
        log: Option<PathBuf>,
        /// Print final body states as JSON
        #[arg(long)]
        json: bool,
    },
    /// Re-run a scene and compare against a recorded hash log
    Verify {
        scene: PathBuf,
        #[arg(long)]
        log: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn load_world(path: &Path) -> Result<Option<World>> {
    let scene: SceneDef = load_config(path)?;
    match World::from_scene(&scene) {
        Ok(w) => Ok(Some(w)),
        Err(e @ PhysError::Invalid(_)) => {
            eprintln!("invalid scene: {e}");
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Run {
            scene,
            steps,
            every,
            log,
            json,
        } => {
            let Some(mut world) = load_world(&scene)? else {
                return Ok(false);
            };
            let mut text = format!(
                "# phys-sim2d hash log\n# scene {}\n# dt {} steps {steps} every {every}\n",
                scene.display(),
                world.dt
            );
            let mut count = 0;
            simulate(&mut world, steps, every, |s, h| {
                let _ = writeln!(text, "{s} {h:016x}");
                count += 1;
            });
            if let Some(path) = &log {
                std::fs::write(path, &text)
                    .with_context(|| format!("writing {}", path.display()))?;
            }
            let final_hash = world.state_hash();
            if json {
                let bodies: Vec<_> = world
                    .bodies
                    .iter()
                    .map(|b| {
                        serde_json::json!({"name": b.name, "pos": [b.pos.x, b.pos.y],
                        "vel": [b.vel.x, b.vel.y], "angle": b.angle, "angular_velocity": b.ang_vel})
                    })
                    .collect();
                let r = serde_json::json!({"steps": steps, "hashes": count,
                    "final_hash": format!("{final_hash:016x}"),
                    "kinetic_energy": world.kinetic_energy(), "bodies": bodies});
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "simulated {steps} steps of {:.5}s, {count} hashes recorded",
                    world.dt
                );
                for b in &world.bodies {
                    println!(
                        "  {:<12} pos ({:>8.4}, {:>8.4}) vel ({:>8.4}, {:>8.4}) angle {:>8.4}",
                        b.name, b.pos.x, b.pos.y, b.vel.x, b.vel.y, b.angle
                    );
                }
                println!(
                    "kinetic energy {:.6}  final hash {final_hash:016x}",
                    world.kinetic_energy()
                );
            }
            Ok(true)
        }
        Cmd::Verify { scene, log, json } => {
            let mut entries = parse_log(&read_file(&log)?)?;
            entries.sort_by_key(|e| e.0);
            anyhow::ensure!(!entries.is_empty(), "hash log {} is empty", log.display());
            let Some(mut world) = load_world(&scene)? else {
                return Ok(false);
            };
            let last = entries.iter().map(|e| e.0).max().unwrap_or(0);
            let mut idx = 0;
            let mut mismatch: Option<(u64, u64, u64)> = None;
            let mut checked = 0;
            while world.step_count < last && mismatch.is_none() {
                world.step();
                while idx < entries.len() && entries[idx].0 == world.step_count {
                    let h = world.state_hash();
                    checked += 1;
                    if h != entries[idx].1 {
                        mismatch = Some((world.step_count, entries[idx].1, h));
                        break;
                    }
                    idx += 1;
                }
            }
            let ok = mismatch.is_none();
            if json {
                let r = serde_json::json!({"checked": checked, "ok": ok,
                    "first_desync": mismatch.map(|(s, e, g)| serde_json::json!({
                        "step": s, "expected": format!("{e:016x}"), "got": format!("{g:016x}")}))});
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else if let Some((s, e, g)) = mismatch {
                println!("DESYNC at step {s}: expected {e:016x}, got {g:016x} ({checked} hashes checked)");
            } else {
                println!("in sync: {checked} hashes match up to step {last}");
            }
            Ok(ok)
        }
    }
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
