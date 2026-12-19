use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_physics::ccd::{analyze, bench, CcdConfig, Risk};
use gdt_physics::common::{exit_with, load_config};
use std::path::PathBuf;

/// Tunneling-risk detector. `check` flags mover/collider pairs whose travel
/// per step exceeds the combined depth (exit 1 unless the mover has ccd = true);
/// `bench` measures discrete-vs-swept miss rates with a Monte-Carlo test bench.
#[derive(Parser)]
#[command(name = "phys-ccd", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyze a config of movers and colliders
    Check {
        config: PathBuf,
        /// Also fail on push-through risk
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
    },
    /// Swept-sphere test bench: miss rate of discrete detection per substep count
    Bench {
        #[arg(long, default_value_t = 120.0)]
        speed: f64,
        #[arg(long, default_value_t = 0.05)]
        radius: f64,
        #[arg(long, default_value_t = 0.2)]
        thickness: f64,
        #[arg(long, default_value_t = 1.0 / 60.0)]
        dt: f64,
        #[arg(long, default_value_t = 8)]
        max_substeps: u32,
        #[arg(long, default_value_t = 10000)]
        trials: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Fail if the single-step miss rate exceeds this fraction
        #[arg(long, default_value_t = 1.0)]
        max_miss_rate: f64,
        #[arg(long)]
        json: bool,
    },
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Check {
            config,
            strict,
            json,
        } => {
            let cfg: CcdConfig = load_config(&config)?;
            anyhow::ensure!(
                cfg.timestep > 0.0 && cfg.timestep.is_finite(),
                "timestep must be > 0"
            );
            for m in &cfg.movers {
                anyhow::ensure!(m.radius >= 0.0, "mover '{}': radius must be >= 0", m.name);
            }
            let pairs = analyze(&cfg);
            let bad = |p: &&gdt_physics::ccd::PairRisk| {
                !p.has_ccd && (p.risk == Risk::Tunnel || (strict && p.risk == Risk::PushThrough))
            };
            let failing = pairs.iter().filter(bad).count();
            let ok = failing == 0;
            if json {
                let r = serde_json::json!({"timestep": cfg.timestep, "substeps": cfg.substeps,
                    "pairs": pairs, "failing": failing, "ok": ok});
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("timestep {:.5}s x {} substeps", cfg.timestep, cfg.substeps);
                println!(
                    "{:<14} {:<14} {:>10} {:>10} {:>12} {:>6}  risk",
                    "mover", "collider", "travel", "depth", "max m/s", "subst"
                );
                for p in &pairs {
                    let risk = match p.risk {
                        Risk::Safe => "safe",
                        Risk::PushThrough => "push-through",
                        Risk::Tunnel => "TUNNEL",
                    };
                    let note = if p.has_ccd && p.risk != Risk::Safe {
                        " (ccd on)"
                    } else if p.risk == Risk::Tunnel {
                        " -> enable CCD"
                    } else {
                        ""
                    };
                    println!(
                        "{:<14} {:<14} {:>10.4} {:>10.4} {:>12.2} {:>6}  {risk}{note}",
                        p.mover,
                        p.collider,
                        p.travel_per_step,
                        p.combined_depth,
                        p.max_safe_speed,
                        p.substeps_needed
                    );
                }
                println!(
                    "{failing} pair(s) need CCD: {}",
                    if ok { "OK" } else { "FAIL" }
                );
            }
            Ok(ok)
        }
        Cmd::Bench {
            speed,
            radius,
            thickness,
            dt,
            max_substeps,
            trials,
            seed,
            max_miss_rate,
            json,
        } => {
            anyhow::ensure!(
                dt > 0.0 && radius >= 0.0 && thickness >= 0.0,
                "bad bench parameters"
            );
            let rows = bench(speed, radius, thickness, dt, max_substeps, trials, seed);
            let ok = rows.first().is_none_or(|r| r.miss_rate <= max_miss_rate);
            if json {
                let r = serde_json::json!({"speed": speed, "radius": radius, "thickness": thickness,
                    "dt": dt, "trials": trials, "rows": rows, "ok": ok});
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "sphere r={radius} at {speed} m/s vs wall {thickness} m, dt {dt:.5}, {trials} trials"
                );
                println!(
                    "{:>8} {:>10} {:>10} {:>8} {:>9}",
                    "substeps", "swept", "discrete", "missed", "miss %"
                );
                for r in &rows {
                    println!(
                        "{:>8} {:>10} {:>10} {:>8} {:>8.2}%",
                        r.substeps,
                        r.swept_hits,
                        r.discrete_hits,
                        r.missed,
                        r.miss_rate * 100.0
                    );
                }
                println!("{}", if ok { "OK" } else { "FAIL" });
            }
            Ok(ok)
        }
    }
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
