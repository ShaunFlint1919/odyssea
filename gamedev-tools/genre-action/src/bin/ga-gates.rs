//! ga-gates: metroidvania ability-gate validator.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::gates::{analyze, Graph, World};
use std::path::PathBuf;

/// Validate a room graph with ability-locked edges: completability, softlocks,
/// required ability order, trick sequence breaks and backtracking distance.
#[derive(Parser)]
#[command(name = "ga-gates", version)]
struct Cli {
    /// World file (TOML or JSON).
    world: PathBuf,
    /// Enable a trick flag (repeatable).
    #[arg(long = "trick")]
    tricks: Vec<String>,
    /// Fail if any single route leg is longer than this.
    #[arg(long)]
    max_leg: Option<u32>,
    /// Fail if tricks cause any sequence break.
    #[arg(long)]
    forbid_breaks: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let w: World = load_config(&cli.world)?;
    let g = Graph::compile(&w)?;
    let r = analyze(&g, &cli.tricks);
    let mut fails = Vec::new();
    if !r.completable {
        fails.push("goal is not reachable".to_string());
    }
    for s in &r.softlock_rooms {
        fails.push(format!(
            "softlock: room {s} cannot return to start or reach goal"
        ));
    }
    if let Some(m) = cli.max_leg {
        if r.max_leg > m {
            fails.push(format!("backtracking leg of {} exceeds {m}", r.max_leg));
        }
    }
    if cli.forbid_breaks && !r.sequence_breaks.is_empty() {
        fails.push(format!("{} sequence break(s)", r.sequence_breaks.len()));
    }
    let ok = fails.is_empty();
    if cli.json {
        gdt_genre_action::print_json(
            &serde_json::json!({ "report": r, "failures": fails, "ok": ok }),
        )?;
    } else {
        println!("rooms: {}  abilities: {}", g.names.len(), g.abilities.len());
        println!("completable: {}", r.completable);
        for (a, s) in &r.ability_spheres {
            println!(
                "  {a:<16} sphere {}",
                s.map_or("never".to_string(), |s| s.to_string())
            );
        }
        println!("required order: {}", r.required_abilities.join(" -> "));
        if !r.unobtainable_abilities.is_empty() {
            println!("unobtainable: {}", r.unobtainable_abilities.join(", "));
        }
        for b in &r.sequence_breaks {
            println!("sequence break: {b}");
        }
        println!(
            "route ({} total, longest leg {}):",
            r.route_length, r.max_leg
        );
        for l in &r.route {
            println!(
                "  {} -> {} [{}] +{}",
                l.from,
                l.to,
                l.collects.join(","),
                l.distance
            );
        }
        for f in &fails {
            println!("FAIL: {f}");
        }
        if ok {
            println!("PASS");
        }
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    gdt_genre_action::finish(run(Cli::parse()))
}
