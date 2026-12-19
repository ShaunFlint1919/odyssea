//! esp-ladder: ranked-ladder season simulator with tier distribution targets.

use clap::Parser;
use gdt_esports::common::{cli, load};
use gdt_esports::ladder::{self, LadderCfg};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-ladder",
    about = "Ranked ladder: MMR -> tiers/divisions with promotion, protection and decay; season Monte Carlo vs tier targets"
)]
struct Args {
    /// Ladder config (TOML/JSON); see fixtures/ladder_*.toml for every field.
    config: PathBuf,
    /// Independent seasons to simulate and average.
    #[arg(long, default_value_t = 4)]
    replicas: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Override the player count.
    #[arg(long)]
    players: Option<usize>,
    /// Override the season length in days.
    #[arg(long)]
    days: Option<usize>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let mut cfg: LadderCfg = load(&a.config)?;
        if let Some(p) = a.players {
            cfg.players = p;
        }
        if let Some(d) = a.days {
            cfg.days = d;
        }
        let stats = ladder::simulate(&cfg, a.seed, a.replicas)?;
        let r = ladder::report(&cfg, &stats);
        let text = if a.json {
            cli::json(&r)?
        } else {
            let mut s = format!(
                "{} players x {} days x {} replicas: {} games/season, skill-rank corr {:.3}, lagging {:.2}%, unranked {:.2}%\n",
                cfg.players, cfg.days, a.replicas, r.games_per_replica, r.mean_skill_rank_corr, r.lagging_pct, r.unranked_pct
            );
            for t in &r.tiers {
                let bar = "#".repeat((t.pct / 2.0).round() as usize);
                s.push_str(&format!(
                    "  {:<12} {:>6.2}%  {:<10} {:<40}{}\n",
                    t.tier,
                    t.pct,
                    t.target_pct
                        .map(|x| format!("(target {x})"))
                        .unwrap_or_default(),
                    bar,
                    if t.ok { "" } else { "  OFF TARGET" }
                ));
            }
            s.push_str(&format!(
                "divisions: {}\n",
                r.division_pct
                    .iter()
                    .map(|p| format!("{p:.1}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
            s.push_str(if r.ok {
                "ladder OK\n"
            } else {
                "ladder FAILED\n"
            });
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(r.ok)
    })
}
