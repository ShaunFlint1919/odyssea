//! ai-crowd: crowd steering simulation with collision / throughput / stuck metrics.

use clap::Parser;
use gdt_ai::common::{cli, load_toml, Grid, Rng};
use gdt_ai::crowd::{Crowd, Params};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-crowd",
    about = "Crowd steering sim (flow field + boids + simplified RVO); fails on stuck agents, collisions or low arrival"
)]
struct Args {
    /// Map with `A` spawn cells and `G` goal cells.
    map: PathBuf,
    /// Steering parameters TOML (any subset of: radius, max_speed, dt, neighbor_radius,
    /// w_separation, w_alignment, w_cohesion, w_walls, rvo_samples, rvo_horizon, stuck_window, stuck_distance).
    #[arg(long)]
    params: Option<PathBuf>,
    /// Spawn this many agents on random `A` cells instead of one per `A` cell.
    #[arg(long)]
    agents: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 2000)]
    ticks: usize,
    /// Fail if more agents than this are stuck at the end.
    #[arg(long, default_value_t = 0)]
    max_stuck: usize,
    /// Fail if fewer than this fraction of agents arrive.
    #[arg(long, default_value_t = 1.0)]
    min_arrived: f64,
    /// Fail if overlapping agent pairs (summed over ticks) exceed this.
    #[arg(long)]
    max_collisions: Option<usize>,
    /// Write final agent positions as JSON here.
    #[arg(long)]
    dump: Option<PathBuf>,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ParamFile {
    radius: Option<f64>,
    max_speed: Option<f64>,
    dt: Option<f64>,
    neighbor_radius: Option<f64>,
    w_separation: Option<f64>,
    w_alignment: Option<f64>,
    w_cohesion: Option<f64>,
    w_walls: Option<f64>,
    rvo_samples: Option<usize>,
    rvo_horizon: Option<f64>,
    stuck_window: Option<usize>,
    stuck_distance: Option<f64>,
}

fn params(path: Option<&PathBuf>) -> anyhow::Result<Params> {
    let mut p = Params::default();
    let Some(path) = path else { return Ok(p) };
    let f: ParamFile = load_toml(path)?;
    macro_rules! set {
        ($($k:ident),*) => { $( if let Some(v) = f.$k { p.$k = v; } )* };
    }
    set!(
        radius,
        max_speed,
        dt,
        neighbor_radius,
        w_separation,
        w_alignment,
        w_cohesion,
        w_walls,
        rvo_samples,
        rvo_horizon,
        stuck_window,
        stuck_distance
    );
    if p.dt <= 0.0 || p.max_speed <= 0.0 || p.radius <= 0.0 {
        anyhow::bail!("dt, max_speed and radius must be > 0");
    }
    Ok(p)
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let grid = Grid::load(&a.map)?;
    let p = params(a.params.as_ref())?;
    let goals = grid.markers.get(&'G').cloned().unwrap_or_default();
    let cells = grid.markers.get(&'A').cloned().unwrap_or_default();
    if goals.is_empty() || cells.is_empty() {
        anyhow::bail!("map needs at least one `A` (spawn) and one `G` (goal) cell");
    }
    let spawns = match a.agents {
        None => cells,
        Some(n) => {
            let mut rng = Rng::new(a.seed ^ 0xA11CE);
            (0..n).map(|_| cells[rng.below(cells.len())]).collect()
        }
    };
    let mut crowd = Crowd::new(&grid, &goals, &spawns, p, a.seed);
    let m = crowd.run(a.ticks);
    let mut problems = Vec::new();
    if m.stuck > a.max_stuck {
        problems.push(format!("{} stuck agents (max {})", m.stuck, a.max_stuck));
    }
    let frac = m.arrived as f64 / m.agents.max(1) as f64;
    if frac + 1e-12 < a.min_arrived {
        problems.push(format!(
            "only {}/{} agents arrived ({:.0}% < {:.0}%)",
            m.arrived,
            m.agents,
            frac * 100.0,
            a.min_arrived * 100.0
        ));
    }
    if let Some(max) = a.max_collisions {
        if m.collision_pair_ticks > max {
            problems.push(format!(
                "{} overlapping pair-ticks (max {max})",
                m.collision_pair_ticks
            ));
        }
    }
    if let Some(path) = &a.dump {
        let agents: Vec<_> = crowd
            .agents
            .iter()
            .map(|ag| serde_json::json!({"pos": [ag.p.0, ag.p.1], "vel": [ag.v.0, ag.v.1], "arrived_tick": ag.arrived_at}))
            .collect();
        cli::emit(Some(path), &serde_json::to_string_pretty(&agents)?)?;
    }
    let m = &crowd.metrics;
    let ok = problems.is_empty();
    if a.json {
        let v = serde_json::json!({"map": a.map.display().to_string(), "metrics": m, "params": crowd.params, "problems": problems, "ok": ok});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {} agents, {} ticks ({:.1}s)",
            a.map.display(),
            m.agents,
            m.ticks,
            m.ticks as f64 * crowd.params.dt
        );
        println!(
            "  arrived    {}/{}  mean time {:.2}s  throughput {:.2}/s",
            m.arrived, m.agents, m.mean_arrival_time, m.throughput
        );
        println!(
            "  collisions {} pair-ticks, max penetration {:.3}",
            m.collision_pair_ticks, m.max_penetration
        );
        println!("  stuck      {}", m.stuck);
        for p in &problems {
            println!("  FAIL {p}");
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok.into())
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
