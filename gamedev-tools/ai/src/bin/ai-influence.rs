//! ai-influence: influence / threat maps with frontlines and safest / most-contested cells.

use clap::Parser;
use gdt_ai::common::{cli, load_json, resolve_relative, Grid};
use gdt_ai::influence::{owner_name, propagate, Config};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-influence",
    about = "Influence map generator (propagation + decay); fails when designer ownership expectations are violated"
)]
struct Args {
    /// Scenario JSON: map, teams, units [{team,pos,strength}], decay, momentum, iterations, expect [{cell, owner}].
    scenario: PathBuf,
    /// Override decay per tile.
    #[arg(long)]
    decay: Option<f64>,
    /// Override iteration count.
    #[arg(long)]
    iterations: Option<usize>,
    /// Write the ownership map (ASCII) here.
    #[arg(long)]
    ascii: Option<PathBuf>,
    /// Write raw per-team influence values (JSON) here.
    #[arg(long)]
    values: Option<PathBuf>,
    /// Emit JSON summary.
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let mut cfg: Config = load_json(&a.scenario)?;
    if let Some(d) = a.decay {
        cfg.decay = d;
    }
    if let Some(i) = a.iterations {
        cfg.iterations = i;
    }
    if cfg.teams.is_empty() {
        anyhow::bail!("scenario lists no teams");
    }
    let grid = Grid::load(&resolve_relative(&a.scenario, &cfg.map))?;
    let im = propagate(&grid, &cfg).map_err(anyhow::Error::msg)?;
    let (summary, owners) = im.summarize(&grid, &cfg);
    let ascii = im.render(&grid, &owners);
    if let Some(p) = &a.ascii {
        cli::emit(Some(p), &ascii)?;
    }
    if let Some(p) = &a.values {
        let v = serde_json::json!({"width": grid.width, "height": grid.height, "teams": im.teams, "values": im.maps});
        cli::emit(Some(p), &serde_json::to_string(&v)?)?;
    }
    let mut problems = Vec::new();
    for e in &cfg.expect {
        if e.cell.0 >= grid.width || e.cell.1 >= grid.height {
            anyhow::bail!("expectation cell {:?} outside the map", e.cell);
        }
        let got = owner_name(&im.teams, owners[grid.idx(e.cell.0, e.cell.1)]);
        if got != e.owner {
            problems.push(format!(
                "cell {:?}: expected {} but owner is {got}",
                e.cell, e.owner
            ));
        }
    }
    let ok = problems.is_empty();
    if a.json {
        let v = serde_json::json!({"scenario": a.scenario.display().to_string(), "summary": summary, "problems": problems, "ok": ok});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {} teams, {} units, {} iterations",
            a.scenario.display(),
            cfg.teams.len(),
            cfg.units.len(),
            cfg.iterations
        );
        for (t, n) in &summary.owned_cells {
            println!("  {t:10} owns {n} cells");
        }
        println!(
            "  contested {}  frontline {}",
            summary.contested_cells, summary.frontline_cells
        );
        for (t, c, m) in &summary.safest {
            println!("  safest for {t:10} {c:?} (margin {m:.3})");
        }
        if let Some((c, v)) = summary.most_contested {
            println!("  most contested {c:?} (runner-up influence {v:.3})");
        }
        if a.ascii.is_none() && grid.width <= 80 {
            print!("{ascii}");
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
