//! ai-pathbench: benchmark and verify grid pathfinders against scenario files.

use anyhow::{bail, Context};
use clap::Parser;
use gdt_ai::common::{cli, load_json, parse_xy, resolve_relative, Grid};
use gdt_ai::pathbench::{judge, Algo, CaseReport, Scenario, Searcher};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "ai-pathbench",
    about = "Run Dijkstra / A* / JPS on grid maps; fail on suboptimal or missing paths"
)]
struct Args {
    /// Scenario JSON: {"map": "file.txt", "connectivity": 8, "cases": [{"start":[x,y],"goal":[x,y],"optimal":12.3}]}
    #[arg(long, conflicts_with = "map")]
    scenario: Option<PathBuf>,
    /// Single query mode: map file (ASCII, MovingAI .map or JSON).
    #[arg(long, requires_all = ["from", "to"])]
    map: Option<PathBuf>,
    /// Start "x,y" (single query mode).
    #[arg(long)]
    from: Option<String>,
    /// Goal "x,y" (single query mode).
    #[arg(long)]
    to: Option<String>,
    /// Algorithms to run (comma separated).
    #[arg(long, value_delimiter = ',', default_value = "dijkstra,astar,jps")]
    algo: Vec<String>,
    /// Use 4-connectivity (overrides the scenario).
    #[arg(long)]
    four: bool,
    /// Repetitions per case for timing.
    #[arg(long, default_value_t = 1)]
    repeat: u32,
    /// Cost tolerance.
    #[arg(long, default_value_t = 1e-4)]
    eps: f64,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn parse_algos(v: &[String]) -> anyhow::Result<Vec<Algo>> {
    v.iter()
        .map(|s| match s.trim() {
            "dijkstra" => Ok(Algo::Dijkstra),
            "astar" | "a*" => Ok(Algo::Astar),
            "jps" => Ok(Algo::Jps),
            o => bail!("unknown algorithm {o:?} (dijkstra, astar, jps)"),
        })
        .collect()
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let algos = parse_algos(&a.algo)?;
    if let Some(map) = &a.map {
        let grid = Grid::load(map)?;
        let from = parse_xy(a.from.as_deref().unwrap_or_default()).map_err(anyhow::Error::msg)?;
        let to = parse_xy(a.to.as_deref().unwrap_or_default()).map_err(anyhow::Error::msg)?;
        for p in [from, to] {
            if p.0 >= grid.width || p.1 >= grid.height {
                bail!("point {p:?} outside {}x{} map", grid.width, grid.height);
            }
        }
        let mut s = Searcher::new(&grid);
        let mut out = Vec::new();
        for &al in &algos {
            if al == Algo::Jps && (a.four || !grid.is_uniform()) {
                continue;
            }
            let r = s.find(&grid, al, !a.four, from, to);
            out.push(serde_json::json!({"algo": al.name(), "result": r}));
            if !a.json {
                match &r {
                    Some(r) => println!(
                        "{:9} cost {:.4}  expanded {:6}  waypoints {}",
                        al.name(),
                        r.cost,
                        r.expanded,
                        r.path.len()
                    ),
                    None => println!("{:9} no path", al.name()),
                }
            }
        }
        if a.json {
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        return Ok(cli::Outcome::Pass);
    }
    let Some(scn_path) = &a.scenario else {
        bail!("pass --scenario FILE or --map FILE --from x,y --to x,y");
    };
    let scn: Scenario = load_json(scn_path)?;
    let map_path = resolve_relative(scn_path, &scn.map);
    let grid =
        Grid::load(&map_path).with_context(|| format!("loading map for {}", scn_path.display()))?;
    let eight = !a.four && scn.connectivity == 8;
    let mut searcher = Searcher::new(&grid);
    let mut reports = Vec::new();
    let mut skipped = Vec::new();
    for &al in &algos {
        if al == Algo::Jps && (!eight || !grid.is_uniform()) {
            skipped.push("jps (needs uniform-cost 8-connected map)");
            continue;
        }
        for (ci, c) in scn.cases.iter().enumerate() {
            for p in [c.start, c.goal] {
                if p.0 >= grid.width || p.1 >= grid.height {
                    bail!(
                        "case {ci}: point {p:?} outside {}x{} map",
                        grid.width,
                        grid.height
                    );
                }
            }
            let t0 = Instant::now();
            let mut res = None;
            for _ in 0..a.repeat.max(1) {
                res = searcher.find(&grid, al, eight, c.start, c.goal);
            }
            let micros = t0.elapsed().as_micros() / a.repeat.max(1) as u128;
            let problem = judge(&grid, eight, &res, c.optimal, a.eps);
            reports.push(CaseReport {
                case: ci,
                algo: al.name(),
                cost: res.as_ref().map(|r| r.cost),
                optimal: c.optimal,
                expanded: res.as_ref().map_or(0, |r| r.expanded),
                micros,
                ok: problem.is_none(),
                problem,
            });
        }
    }
    let failures = reports.iter().filter(|r| !r.ok).count();
    if a.json {
        let v = serde_json::json!({
            "map": map_path.display().to_string(),
            "eight_connected": eight,
            "cases": scn.cases.len(),
            "skipped": skipped,
            "failures": failures,
            "results": reports,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "map {} ({}x{}, {}-connected), {} cases",
            map_path.display(),
            grid.width,
            grid.height,
            if eight { 8 } else { 4 },
            scn.cases.len()
        );
        for al in &algos {
            let rs: Vec<_> = reports.iter().filter(|r| r.algo == al.name()).collect();
            if rs.is_empty() {
                continue;
            }
            let exp: usize = rs.iter().map(|r| r.expanded).sum();
            let us: u128 = rs.iter().map(|r| r.micros).sum();
            let bad = rs.iter().filter(|r| !r.ok).count();
            println!(
                "  {:9} expanded {:8}  time {:8} us  failures {}",
                al.name(),
                exp,
                us,
                bad
            );
        }
        for s in &skipped {
            println!("  skipped {s}");
        }
        for r in reports.iter().filter(|r| !r.ok) {
            println!(
                "  FAIL case {} [{}]: {}",
                r.case,
                r.algo,
                r.problem.as_deref().unwrap_or("")
            );
        }
        println!("{}", if failures == 0 { "PASS" } else { "FAIL" });
    }
    Ok((failures == 0).into())
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
