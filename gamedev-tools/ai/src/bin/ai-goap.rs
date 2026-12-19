//! ai-goap: plan every goal of a GOAP domain and report unreachable goals.

use clap::Parser;
use gdt_ai::common::{cli, load_toml};
use gdt_ai::goap::{Domain, Planner, Problem};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-goap",
    about = "GOAP planner (A* over world-state bitsets); fails on unreachable goals"
)]
struct Args {
    /// Domain TOML: start = {fact = bool}, [[actions]] name/cost/pre/effects, [[goals]] name/want.
    domain: PathBuf,
    /// Only plan this goal.
    #[arg(long)]
    goal: Option<String>,
    /// Override start facts, e.g. --set has_axe=true,hungry=false
    #[arg(long, value_delimiter = ',')]
    set: Vec<String>,
    /// Node expansion limit per goal.
    #[arg(long, default_value_t = 200_000)]
    max_nodes: usize,
    /// Treat lint warnings (dead actions, no-op actions) as failures.
    #[arg(long)]
    strict: bool,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let mut domain: Domain = load_toml(&a.domain)?;
    for kv in &a.set {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--set expects fact=bool, got {kv:?}"))?;
        domain.start.insert(k.trim().to_string(), v.trim().parse()?);
    }
    let p = Problem::compile(&domain)?;
    if p.goals.is_empty() {
        anyhow::bail!("domain has no [[goals]]");
    }
    let mut planner = Planner::new(a.max_nodes);
    let mut warnings = p.lint();
    for d in planner.dead_actions(&p) {
        warnings.push(format!(
            "action {d:?} is never applicable from the start state"
        ));
    }
    let mut plans = Vec::new();
    for (name, cond) in &p.goals {
        if a.goal.as_ref().is_some_and(|g| g != name) {
            continue;
        }
        plans.push(planner.plan(&p, p.start, *cond, name));
    }
    if plans.is_empty() {
        anyhow::bail!("no goal named {:?}", a.goal.unwrap_or_default());
    }
    let unreachable = plans.iter().filter(|p| !p.found).count();
    let ok = unreachable == 0 && (!a.strict || warnings.is_empty());
    if a.json {
        let v = serde_json::json!({
            "domain": a.domain.display().to_string(),
            "facts": p.facts, "start": p.describe(p.start),
            "plans": plans, "warnings": warnings, "unreachable": unreachable, "ok": ok,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {} facts, {} actions, start {:?}",
            a.domain.display(),
            p.facts.len(),
            p.actions.len(),
            p.describe(p.start)
        );
        for pl in &plans {
            if pl.found {
                println!(
                    "  goal {:16} cost {:3}  [{}]  ({} expanded)",
                    pl.goal,
                    pl.cost,
                    pl.actions.join(" -> "),
                    pl.expanded
                );
            } else {
                let why = if pl.hit_limit {
                    "search limit hit"
                } else {
                    "unreachable"
                };
                println!(
                    "  goal {:16} FAIL {why} ({} expanded)",
                    pl.goal, pl.expanded
                );
            }
        }
        for w in &warnings {
            println!("  warning: {w}");
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok.into())
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
