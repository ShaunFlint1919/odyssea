//! esp-stats: player/team stat aggregation, side balance and leaderboards.

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::stats::{self, Data};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-stats",
    about = "Stat aggregation: per-10-min rates, KDA with bootstrap CI, win rates by map/side with Wilson CI, leaderboards"
)]
struct Args {
    /// Match data JSON: {"matches": [{id, map, duration_s, teams: [{name, side, won, players: [...]}]}]}.
    #[arg(long, required_unless_present = "generate")]
    data: Option<PathBuf>,
    /// Generate a synthetic season with this many matches instead.
    #[arg(long)]
    generate: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Leaderboard metric: kda, kills_p10, damage_pm, objectives_p10, win_rate, deaths_p10.
    #[arg(long, default_value = "kda")]
    metric: String,
    #[arg(long, default_value_t = 3)]
    min_matches: usize,
    #[arg(long, default_value_t = 10)]
    top: usize,
    /// Leaderboard format: text, csv, md.
    #[arg(long, default_value = "text", value_parser = ["text", "csv", "md"])]
    format: String,
    /// Normal quantile for the confidence intervals.
    #[arg(long, default_value_t = 1.96)]
    z: f64,
    /// Bootstrap resamples for KDA intervals.
    #[arg(long, default_value_t = 1000)]
    bootstrap: usize,
    /// Exit 1 if any map/side win rate interval excludes 50%.
    #[arg(long)]
    check_balance: bool,
    /// Also write the leaderboard to this file (format from --format).
    #[arg(long)]
    leaderboard: Option<PathBuf>,
    #[arg(long)]
    save: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let d: Data = match (&a.data, a.generate) {
            (Some(p), _) => load(p)?,
            (None, Some(n)) => stats::generate(n, a.seed),
            _ => anyhow::bail!("need --data or --generate"),
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&d)?)?;
        }
        let issues = stats::validate(&d);
        if !issues.is_empty() {
            let t = if a.json {
                cli::json(&serde_json::json!({"ok": false, "issues": issues}))?
            } else {
                issues
                    .iter()
                    .map(|i| format!("ISSUE: {i}\n"))
                    .collect::<String>()
                    + "data INVALID\n"
            };
            cli::emit(&t, a.out.as_deref())?;
            return Ok(false);
        }
        let r = stats::aggregate(&d, a.z, a.bootstrap, a.seed)?;
        let lb = stats::leaderboard(&r, &a.metric, a.min_matches)?;
        let lb: Vec<_> = lb.into_iter().take(a.top).collect();
        let table = stats::render_table(&lb, &a.format);
        if let Some(p) = &a.leaderboard {
            write_file(p, &table)?;
        }
        let unbalanced: Vec<_> = r.side_balance.iter().filter(|s| s.imbalanced).collect();
        let ok = !a.check_balance || unbalanced.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({"ok": ok, "report": r, "leaderboard": lb}))?
        } else {
            let mut s = format!(
                "{} matches, {} players, {} teams\n",
                d.matches.len(),
                r.players.len(),
                r.teams.len()
            );
            s.push_str(&format!(
                "leaderboard by {} (min {} matches):\n{table}",
                a.metric, a.min_matches
            ));
            s.push_str("teams:\n");
            for t in &r.teams {
                s.push_str(&format!(
                    "  {:<18} {:>3}-{:<3} {:.3} [{:.3}, {:.3}]  {}\n",
                    t.name,
                    t.overall.wins,
                    t.overall.n - t.overall.wins,
                    t.overall.rate,
                    t.overall.ci.0,
                    t.overall.ci.1,
                    t.by_map
                        .iter()
                        .map(|(m, x)| format!("{m} {}/{}", x.wins, x.n))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            s.push_str("side balance:\n");
            for b in &r.side_balance {
                s.push_str(&format!(
                    "  {:<10} {:<8} {:>4}/{:<4} {:.3} [{:.3}, {:.3}]{}\n",
                    b.map,
                    b.side,
                    b.rate.wins,
                    b.rate.n,
                    b.rate.rate,
                    b.rate.ci.0,
                    b.rate.ci.1,
                    if b.imbalanced { "  IMBALANCED" } else { "" }
                ));
            }
            s.push_str(if ok {
                "stats OK\n"
            } else {
                "side balance FAILED\n"
            });
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
