use anyhow::Result;
use clap::Parser;
use gdt_physics::common::{exit_with, load_config};
use gdt_physics::suspension::{evaluate, Corner, SuspensionFile};
use std::path::PathBuf;

/// Spring/damper tuner: mass + natural frequency + damping ratio -> stiffness
/// and damping; simulates the step response (overshoot, rise, settling) and
/// checks integrator stability at the game timestep. Exit 1 when a corner
/// violates its overshoot/settling limits or is unstable at the game dt.
#[derive(Parser)]
#[command(name = "phys-suspension", version)]
struct Cli {
    /// TOML/JSON file with `game_dt` and `[[corner]]` entries
    #[arg(long, conflicts_with_all = ["mass", "freq", "zeta"])]
    config: Option<PathBuf>,
    /// Sprung mass (kg)
    #[arg(long)]
    mass: Option<f64>,
    /// Natural frequency (Hz)
    #[arg(long)]
    freq: Option<f64>,
    /// Damping ratio (1 = critical)
    #[arg(long)]
    zeta: Option<f64>,
    /// Overshoot limit in percent
    #[arg(long)]
    max_overshoot: Option<f64>,
    /// 2% settling-time limit in seconds
    #[arg(long)]
    max_settle: Option<f64>,
    /// Game physics timestep (overrides the file)
    #[arg(long)]
    game_dt: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let (corners, file_dt) = match &cli.config {
        Some(p) => {
            let f: SuspensionFile = load_config(p)?;
            (f.corners, Some(f.game_dt))
        }
        None => {
            let (Some(mass), Some(frequency), Some(damping_ratio)) = (cli.mass, cli.freq, cli.zeta)
            else {
                anyhow::bail!("give --config <file> or all of --mass, --freq, --zeta");
            };
            (
                vec![Corner {
                    name: "corner".into(),
                    mass,
                    frequency,
                    damping_ratio,
                    max_overshoot: cli.max_overshoot,
                    max_settle: cli.max_settle,
                }],
                None,
            )
        }
    };
    let game_dt = cli.game_dt.or(file_dt).unwrap_or(1.0 / 60.0);
    anyhow::ensure!(game_dt > 0.0, "game dt must be > 0");
    for c in &corners {
        anyhow::ensure!(
            c.mass > 0.0 && c.frequency > 0.0 && c.damping_ratio >= 0.0,
            "corner '{}': mass and frequency must be > 0, damping ratio >= 0",
            c.name
        );
    }
    let reports: Vec<_> = corners.iter().map(|c| evaluate(c, game_dt)).collect();
    let ok = reports.iter().all(|r| r.failures.is_empty());
    if cli.json {
        let r = serde_json::json!({"game_dt": game_dt, "corners": reports, "ok": ok});
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!("game dt {game_dt:.5}s");
        for r in &reports {
            let m = &r.response;
            println!(
                "{}: k {:.1} N/m, c {:.1} N.s/m (critical {:.1})",
                r.name, r.tuning.stiffness, r.tuning.damping, r.tuning.critical_damping
            );
            println!(
                "  overshoot {:.2}% (theory {:.2}%), peak at {:.3}s, rise {}, settle {}",
                m.overshoot_pct,
                r.analytic_overshoot_pct,
                m.peak_time,
                m.rise_time.map_or("-".into(), |t| format!("{t:.3}s")),
                m.settling_time
                    .map_or("never".into(), |t| format!("{t:.3}s"))
            );
            println!(
                "  semi-implicit Euler spectral radius at game dt: {:.4} ({})",
                r.game_dt_radius,
                if r.game_dt_radius < 1.0 {
                    "stable"
                } else {
                    "UNSTABLE"
                }
            );
            for f in &r.failures {
                println!("  FAIL: {f}");
            }
        }
        println!("{}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
