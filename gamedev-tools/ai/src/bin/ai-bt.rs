//! ai-bt: validate behaviour trees and simulate them against a scripted blackboard timeline.

use clap::{Parser, Subcommand};
use gdt_ai::bt::{load_tree, Sim, Status, Timeline};
use gdt_ai::common::{cli, load_json};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-bt",
    about = "Behaviour tree validator and deterministic tick simulator"
)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// Emit JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Static checks: unknown node types, bad arity, unreachable branches, unwritten blackboard keys.
    Validate {
        tree: PathBuf,
        /// Timeline whose keys count as written by the game.
        #[arg(long)]
        timeline: Option<PathBuf>,
        /// Treat warnings as failures.
        #[arg(long)]
        strict: bool,
    },
    /// Tick the tree against a timeline and check the timeline's expectations.
    Sim {
        tree: PathBuf,
        #[arg(long)]
        timeline: PathBuf,
        /// Override the number of ticks.
        #[arg(long)]
        ticks: Option<u32>,
    },
}

fn status_str(s: Status) -> &'static str {
    match s {
        Status::Success => "success",
        Status::Failure => "failure",
        Status::Running => "running",
    }
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    match a.cmd {
        Cmd::Validate {
            tree,
            timeline,
            strict,
        } => {
            let t = load_tree(&tree)?;
            let keys = match &timeline {
                Some(p) => load_json::<Timeline>(p)?.keys(),
                None => BTreeSet::new(),
            };
            let issues = t.validate(&keys);
            let errors = issues.iter().filter(|i| i.severity == "error").count();
            let warnings = issues.len() - errors;
            let ok = errors == 0 && (!strict || warnings == 0);
            if a.json {
                let v = serde_json::json!({"tree": tree.display().to_string(), "nodes": t.nodes.len(),
                    "errors": errors, "warnings": warnings, "issues": issues, "ok": ok});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{}: {} nodes, {errors} errors, {warnings} warnings",
                    tree.display(),
                    t.nodes.len()
                );
                for i in &issues {
                    println!("  {:7} {}: {}", i.severity, i.node, i.message);
                }
                println!("{}", if ok { "PASS" } else { "FAIL" });
            }
            Ok(ok.into())
        }
        Cmd::Sim {
            tree,
            timeline,
            ticks,
        } => {
            let t = load_tree(&tree)?;
            let tl: Timeline = load_json(&timeline)?;
            let blocking: Vec<_> = t
                .validate(&tl.keys())
                .into_iter()
                .filter(|i| i.severity == "error")
                .collect();
            if let Some(i) = blocking
                .iter()
                .find(|i| i.message.contains("unknown node type") || i.message.contains("children"))
            {
                anyhow::bail!(
                    "tree is structurally invalid ({}: {}); run `ai-bt validate` first",
                    i.node,
                    i.message
                );
            }
            let mut sim = Sim::new(&t, tl.initial.clone());
            let n = ticks.unwrap_or(tl.ticks);
            let mut rows = Vec::with_capacity(n as usize);
            let mut mismatches = Vec::new();
            for tick in 0..n {
                for e in tl.events.iter().filter(|e| e.tick == tick) {
                    for (k, v) in &e.set {
                        sim.bb.insert(k.clone(), v.clone());
                    }
                }
                let st = sim.tick();
                let active = sim.active().unwrap_or("-").to_string();
                for ex in tl.expect.iter().filter(|e| e.tick == tick) {
                    if ex.status.is_some_and(|s| s != st) {
                        mismatches.push(format!(
                            "tick {tick}: status {} expected {}",
                            status_str(st),
                            status_str(ex.status.unwrap())
                        ));
                    }
                    if ex.active.as_ref().is_some_and(|x| *x != active) {
                        mismatches.push(format!(
                            "tick {tick}: active {active:?} expected {:?}",
                            ex.active.as_deref().unwrap_or("")
                        ));
                    }
                }
                rows.push(serde_json::json!({"tick": tick, "status": st, "active": active, "blackboard": sim.bb.clone()}));
            }
            for ex in tl.expect.iter().filter(|e| e.tick >= n) {
                mismatches.push(format!(
                    "expectation at tick {} is beyond the simulated {n} ticks",
                    ex.tick
                ));
            }
            let ok = mismatches.is_empty();
            if a.json {
                let v = serde_json::json!({"ticks": rows, "mismatches": mismatches, "ok": ok});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                for r in &rows {
                    println!(
                        "tick {:>3}  {:8} {}",
                        r["tick"],
                        r["status"].as_str().unwrap_or(""),
                        r["active"].as_str().unwrap_or("")
                    );
                }
                for m in &mismatches {
                    println!("  FAIL {m}");
                }
                println!("{}", if ok { "PASS" } else { "FAIL" });
            }
            Ok(ok.into())
        }
    }
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
