//! ga-survival: survival needs simulator and sustainability checker.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::survival::{analyze, Scenario};
use std::path::PathBuf;

/// Simulate needs draining against food/water sources and crafting; report
/// time-to-death, unobtainable items and whether a greedy survivor lasts.
#[derive(Parser)]
#[command(name = "ga-survival", version)]
struct Cli {
    /// Scenario file (TOML or JSON).
    scenario: PathBuf,
    /// Days to simulate.
    #[arg(long, default_value_t = 7)]
    days: u32,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let s: Scenario = load_config(&cli.scenario)?;
    let r = analyze(&s, cli.days, cli.seed)?;
    let ok = r.problems.is_empty();
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        println!(
            "time to death without action: {:.1} h ({} runs out first)",
            r.time_to_death_h, r.first_depleted
        );
        match r.died_at_h {
            None => println!(
                "greedy survivor lasted {} days, upkeep {:.0}% of time",
                r.days,
                r.upkeep_share * 100.0
            ),
            Some(h) => println!("greedy survivor died at hour {h:.1}"),
        }
        for (n, v) in &r.min_need_ratio {
            println!("  lowest {n}: {:.0}%", v * 100.0);
        }
        for p in &r.problems {
            println!("FAIL: {p}");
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
