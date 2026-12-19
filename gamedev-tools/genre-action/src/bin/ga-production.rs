//! ga-production: city-builder / factory production-chain solver.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::production::{solve, Factory};
use std::path::PathBuf;

/// Solve exact building counts for target outputs, total raw inputs, power and
/// workforce, and flag cycles, raw-supply bottlenecks and budget overruns.
#[derive(Parser)]
#[command(name = "ga-production", version)]
struct Cli {
    /// Factory file (TOML or JSON).
    factory: PathBuf,
    /// Override/add a target, e.g. lamp=12 or lamp=10/3 (per minute). Repeatable.
    #[arg(long = "target")]
    targets: Vec<String>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut f: Factory = load_config(&cli.factory)?;
    for t in &cli.targets {
        let (k, v) = t
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("target must be item=rate"))?;
        f.targets.insert(k.trim().to_string(), v.trim().to_string());
    }
    let r = match solve(&f)? {
        Ok(r) => r,
        Err(cycle) => {
            if cli.json {
                gdt_genre_action::print_json(&serde_json::json!({ "cycle": cycle, "ok": false }))?;
            } else {
                println!("FAIL: recipe cycle {}", cycle.join(" -> "));
            }
            return Ok(false);
        }
    };
    let ok = !r.bottlenecks.iter().any(|b| !b.starts_with("note:"));
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        println!(
            "{:<16} {:<12} {:>10} {:>5} {:>6}",
            "recipe", "building", "exact", "count", "util"
        );
        for l in &r.lines {
            println!(
                "{:<16} {:<12} {:>10} {:>5} {:>5.0}%",
                l.recipe,
                l.building,
                l.exact_buildings,
                l.buildings,
                l.utilization * 100.0
            );
        }
        for (k, v) in &r.raw_per_min {
            println!("raw {k}: {v}/min");
        }
        for (k, v) in &r.surplus_per_min {
            println!("surplus {k}: {v}/min");
        }
        println!("power {:.1} kW, workers {}", r.power_kw, r.workers);
        for b in &r.bottlenecks {
            if b.starts_with("note:") {
                println!("{b}");
            } else {
                println!("FAIL: {b}");
            }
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
