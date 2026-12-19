//! ai-flowfield: generate integration + direction fields for RTS-style group movement.

use clap::Parser;
use gdt_ai::common::{cli, parse_xy, Grid};
use gdt_ai::flowfield::{run_agents, FlowField};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-flowfield",
    about = "Flow-field generator (integration + direction field); fails on unreachable walkable cells"
)]
struct Args {
    /// Map file (ASCII, MovingAI .map or JSON).
    map: PathBuf,
    /// Goal cells "x,y" (repeatable). Defaults to every `G` marker in the map.
    #[arg(long = "goal")]
    goals: Vec<String>,
    /// Use 4-connectivity.
    #[arg(long)]
    four: bool,
    /// Do not fail when some walkable cells cannot reach a goal.
    #[arg(long)]
    allow_unreachable: bool,
    /// Simulate this many agents dropped on random reachable cells.
    #[arg(long, default_value_t = 0)]
    agents: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the ASCII direction field here.
    #[arg(long)]
    ascii: Option<PathBuf>,
    /// Write the full field (dist + dir per cell) as JSON here.
    #[arg(long)]
    field_json: Option<PathBuf>,
    /// Emit JSON summary.
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let grid = Grid::load(&a.map)?;
    let mut goals = Vec::new();
    for g in &a.goals {
        let p = parse_xy(g).map_err(anyhow::Error::msg)?;
        if p.0 >= grid.width || p.1 >= grid.height || grid.cost[grid.idx(p.0, p.1)] == 0 {
            anyhow::bail!("goal {p:?} is outside the map or blocked");
        }
        goals.push(p);
    }
    if goals.is_empty() {
        goals = grid.markers.get(&'G').cloned().unwrap_or_default();
    }
    if goals.is_empty() {
        anyhow::bail!("no goals: pass --goal x,y or put G markers in the map");
    }
    let mut ff = FlowField::new(&grid, !a.four);
    ff.compute(&grid, &goals);
    let stats = ff.stats(&grid);
    let loops = ff.verify();
    let agents = (a.agents > 0).then(|| run_agents(&ff, &grid, a.agents, a.seed));
    if let Some(p) = &a.ascii {
        cli::emit(Some(p), &ff.render(&grid))?;
    }
    if let Some(p) = &a.field_json {
        let dist: Vec<Option<f64>> = ff
            .dist
            .iter()
            .map(|d| d.is_finite().then_some(*d))
            .collect();
        let v = serde_json::json!({"width": grid.width, "height": grid.height, "goals": goals, "dist": dist, "dir": ff.dir});
        cli::emit(Some(p), &serde_json::to_string(&v)?)?;
    }
    let mut problems = Vec::new();
    if stats.unreachable > 0 && !a.allow_unreachable {
        problems.push(format!(
            "{} walkable cells cannot reach any goal",
            stats.unreachable
        ));
    }
    if loops > 0 {
        problems.push(format!("{loops} cells do not descend toward a goal"));
    }
    if let Some(r) = &agents {
        if r.arrived < r.agents {
            problems.push(format!(
                "only {}/{} simulated agents arrived",
                r.arrived, r.agents
            ));
        }
    }
    let ok = problems.is_empty();
    if a.json {
        let v = serde_json::json!({"map": a.map.display().to_string(), "goals": goals, "stats": stats,
            "agents": agents, "problems": problems, "ok": ok});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{} ({}x{}), {} goal(s): reachable {}/{} cells, max cost {:.2}, mean cost {:.2}",
            a.map.display(),
            grid.width,
            grid.height,
            goals.len(),
            stats.reachable,
            stats.walkable,
            stats.max_cost,
            stats.mean_cost
        );
        if let Some(r) = &agents {
            println!(
                "  agents {}: arrived {}, mean steps {:.1}, max steps {}",
                r.agents, r.arrived, r.mean_steps, r.max_steps
            );
        }
        if a.ascii.is_none() && grid.width <= 80 {
            print!("{}", ff.render(&grid));
        }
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
