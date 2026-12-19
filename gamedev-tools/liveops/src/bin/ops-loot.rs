//! ops-loot: loot-table / gacha odds transparency validator with exact pity math.

use clap::Parser;
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::common::load_toml;
use gdt_liveops::loot::{check, flatten, pull_stats, LootConfig};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-loot",
    version,
    about = "Validate loot tables and gacha banners: computed vs published odds, pity disclosure, exact expected pulls (Markov) with a Monte Carlo cross-check"
)]
struct Cli {
    /// Loot/gacha TOML.
    config: PathBuf,
    /// Item to compute pulls-to-obtain for (default: the pity's featured item, if any).
    #[arg(long)]
    item: Option<String>,
    /// Monte Carlo trials for the cross-check.
    #[arg(long, default_value_t = 20_000)]
    trials: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let cfg: LootConfig = load_toml(&cli.config)?;
    let odds = flatten(&cfg)?;
    let target = cli
        .item
        .clone()
        .or_else(|| cfg.pity.as_ref().and_then(|p| p.featured.clone()));
    let stats = match &target {
        Some(t) => Some(pull_stats(&cfg, &odds, t, cli.trials, cli.seed)?),
        None => None,
    };
    let failures = check(&cfg, &odds, stats.as_ref());
    if cli.json {
        print_json(&serde_json::json!({"odds": odds, "pulls": stats, "failures": failures}))?;
    } else {
        println!("{:<24} {:<8} {:>10}", "item", "rarity", "odds");
        for o in &odds {
            println!(
                "{:<24} {:<8} {:>9.4}%",
                o.item,
                o.rarity,
                o.probability * 100.0
            );
        }
        if let Some(s) = &stats {
            println!("pulls to obtain '{}':", s.target);
            println!(
                "  expected {:.2} (Monte Carlo {:.2} over {} trials)",
                s.expected_pulls, s.monte_carlo_mean, s.monte_carlo_trials
            );
            println!(
                "  p50 {}  p90 {}  p99 {}  worst case {}",
                s.p50,
                s.p90,
                s.p99,
                s.worst_case.map_or("unbounded".into(), |w| w.to_string())
            );
            println!(
                "  pity rarity: {:.2} pulls per hit -> consolidated rate {:.4}%",
                s.pulls_per_rarity_hit,
                s.consolidated_rate * 100.0
            );
        }
        for f in &failures {
            println!("FAIL {f}");
        }
        println!("{}", if failures.is_empty() { "PASS" } else { "FAIL" });
    }
    Ok(Outcome::from_ok(failures.is_empty()))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
