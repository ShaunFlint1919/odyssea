use anyhow::{Context, Result};
use clap::Parser;
use gdt_physics::ballistics::{analytic, solve, trajectory, Params};
use gdt_physics::common::exit_with;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Launch-angle solver with gravity and quadratic drag (RK4). Reports low and
/// high arcs, apex, time of flight and impact speed; exports a trajectory CSV.
/// Exit 1 when the target is unreachable (or exceeds --max-tof).
#[derive(Parser)]
#[command(name = "phys-ballistics", version)]
struct Cli {
    /// Muzzle speed (m/s)
    #[arg(long)]
    speed: f64,
    /// Horizontal distance to target (m)
    #[arg(long)]
    x: f64,
    /// Target height relative to the launcher (m)
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    y: f64,
    #[arg(long, default_value_t = 9.81)]
    gravity: f64,
    /// Quadratic drag coefficient k (a = -k|v|v), e.g. 0.5*rho*Cd*A/m
    #[arg(long, default_value_t = 0.0)]
    drag: f64,
    /// Integration step (s)
    #[arg(long, default_value_t = 1e-3)]
    dt: f64,
    /// Fail if the chosen arc takes longer than this (s)
    #[arg(long)]
    max_tof: Option<f64>,
    /// Use the high arc for --csv / --max-tof (default: low arc)
    #[arg(long)]
    high: bool,
    /// Write the chosen trajectory as CSV (t,x,y,vx,vy)
    #[arg(long)]
    csv: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    anyhow::ensure!(cli.speed > 0.0, "--speed must be > 0");
    anyhow::ensure!(cli.x > 0.0, "--x must be > 0");
    anyhow::ensure!(
        cli.gravity > 0.0 && cli.drag >= 0.0,
        "gravity > 0 and drag >= 0 required"
    );
    anyhow::ensure!(cli.dt > 0.0 && cli.dt <= 0.1, "--dt must be in (0, 0.1]");
    let p = Params {
        speed: cli.speed,
        gravity: cli.gravity,
        drag: cli.drag,
        dt: cli.dt,
        max_time: 120.0,
    };
    let hits = solve(&p, cli.x, cli.y);
    let chosen = if cli.high { hits.last() } else { hits.first() };
    let mut ok = chosen.is_some();
    if let (Some(h), Some(limit)) = (chosen, cli.max_tof) {
        ok &= h.time_of_flight <= limit;
    }
    if let (Some(h), Some(path)) = (chosen, &cli.csv) {
        let mut s = String::from("t,x,y,vx,vy\n");
        for st in trajectory(&p, h.angle_deg, cli.x, cli.y.min(0.0) - 1.0) {
            let _ = writeln!(
                s,
                "{:.5},{:.5},{:.5},{:.5},{:.5}",
                st.t, st.x, st.y, st.vx, st.vy
            );
        }
        std::fs::write(path, s).with_context(|| format!("writing {}", path.display()))?;
    }
    let closed = (cli.drag == 0.0)
        .then(|| analytic(cli.speed, cli.gravity, cli.x, cli.y))
        .flatten();
    if cli.json {
        let r = serde_json::json!({"target": [cli.x, cli.y], "speed": cli.speed, "drag": cli.drag,
            "solutions": hits, "closed_form_deg": closed, "reachable": !hits.is_empty(), "ok": ok});
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "target ({}, {}) at {} m/s, g {}, drag k {}",
            cli.x, cli.y, cli.speed, cli.gravity, cli.drag
        );
        if hits.is_empty() {
            println!("target UNREACHABLE");
        }
        for (i, h) in hits.iter().enumerate() {
            let label = if i == 0 { "low " } else { "high" };
            println!(
                "{label} arc: angle {:>7.3} deg  tof {:>7.3} s  apex {:>8.3} m  impact {:>7.3} m/s  (err {:.1e})",
                h.angle_deg, h.time_of_flight, h.apex_height, h.impact_speed, h.error
            );
        }
        if let Some((lo, hi)) = closed {
            println!("closed form (no drag): {lo:.3} / {hi:.3} deg");
        }
        if let (Some(h), Some(limit)) = (chosen, cli.max_tof) {
            println!("time of flight {:.3}s vs limit {limit}s", h.time_of_flight);
        }
        println!("{}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
