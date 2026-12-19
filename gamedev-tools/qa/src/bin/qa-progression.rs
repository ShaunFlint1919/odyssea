use anyhow::Result;
use clap::Parser;
use gdt_qa::common::{finish, read_text};
use gdt_qa::progression;
use std::path::PathBuf;
use std::process::ExitCode;

/// Achievement/progression reachability tester with seeded player-model simulation.
///
/// Exit 1 if any achievement is statically unreachable or misses its
/// `target_p50_minutes` for some player model.
#[derive(Parser)]
#[command(name = "qa-progression", version)]
struct Cli {
    /// Progression rules TOML.
    rules: PathBuf,
    /// Simulated players per model.
    #[arg(long, default_value_t = 200)]
    players: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Override the simulation horizon (minutes).
    #[arg(long)]
    horizon: Option<u32>,
    #[arg(long)]
    json: bool,
}

fn fmt_min(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.0}"))
        .unwrap_or_else(|| "never".into())
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let mut rules = progression::parse_rules(&read_text(&cli.rules)?)?;
    if let Some(h) = cli.horizon {
        rules.horizon_minutes = h;
    }
    let unreachable = progression::static_unreachable(&rules);
    let stats = progression::simulate(&rules, cli.players, cli.seed);
    let over: Vec<_> = stats.iter().filter(|s| s.over_target).collect();
    let pass = unreachable.is_empty() && over.is_empty();
    if cli.json {
        let v = serde_json::json!({
            "unreachable": unreachable, "simulation": stats,
            "over_target": over.len(), "pass": pass
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{} achievements, {} player model(s), {} players each, horizon {} min",
            rules.achievements.len(),
            rules.player_models.len(),
            cli.players,
            rules.horizon_minutes
        );
        for (a, why) in &unreachable {
            println!("UNREACHABLE {a}: {why}");
        }
        println!(
            "{:<22} {:<12} {:>7} {:>7} {:>7}",
            "achievement", "model", "rate", "p50", "p90"
        );
        for s in &stats {
            println!(
                "{:<22} {:<12} {:>6.0}% {:>7} {:>7}{}",
                s.achievement,
                s.model,
                s.unlock_rate * 100.0,
                fmt_min(s.p50_minutes),
                fmt_min(s.p90_minutes),
                if s.over_target { "  OVER TARGET" } else { "" }
            );
        }
        println!(
            "{} unreachable, {} over target -> {}",
            unreachable.len(),
            over.len(),
            if pass { "PASS" } else { "FAIL" }
        );
    }
    Ok(pass)
}

fn main() -> ExitCode {
    finish(run())
}
