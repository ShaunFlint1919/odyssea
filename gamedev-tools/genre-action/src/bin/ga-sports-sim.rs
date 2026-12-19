//! ga-sports-sim: seeded league simulator with competitive-balance metrics.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::sports::{simulate, League};
use std::path::PathBuf;

/// Simulate double round-robin seasons with Poisson scoring and Elo, report a
/// sample table, title odds and balance metrics; fail on runaway favourites.
#[derive(Parser)]
#[command(name = "ga-sports-sim", version)]
struct Cli {
    /// League file (TOML or JSON).
    league: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Monte-Carlo seasons.
    #[arg(long, default_value_t = 500)]
    seasons: u32,
    /// Fail if any team's title odds exceed this.
    #[arg(long, default_value_t = 0.5)]
    max_title_odds: f64,
    /// Fail if the Noll-Scully ratio exceeds this.
    #[arg(long, default_value_t = 2.5)]
    max_noll_scully: f64,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let l: League = load_config(&cli.league)?;
    l.validate()?;
    let r = simulate(&l, cli.seed, cli.seasons);
    let mut fails = Vec::new();
    if let Some(t) = r.teams.iter().find(|t| t.title_odds > cli.max_title_odds) {
        fails.push(format!(
            "{} wins the title {:.0}% of the time",
            t.name,
            t.title_odds * 100.0
        ));
    }
    if r.noll_scully > cli.max_noll_scully {
        fails.push(format!(
            "Noll-Scully {:.2} > {}",
            r.noll_scully, cli.max_noll_scully
        ));
    }
    let ok = fails.is_empty();
    if cli.json {
        gdt_genre_action::print_json(
            &serde_json::json!({ "report": r, "failures": fails, "ok": ok }),
        )?;
    } else {
        println!("{} — {} seasons, seed {}", r.league, r.seasons, r.seed);
        println!(
            "{:<14} {:>3} {:>3} {:>3} {:>3} {:>4} {:>4} {:>4} {:>7} {:>8} {:>7}",
            "team", "P", "W", "D", "L", "GF", "GA", "Pts", "Elo", "avgPts", "title%"
        );
        for t in &r.teams {
            let s = &t.sample_row;
            println!(
                "{:<14} {:>3} {:>3} {:>3} {:>3} {:>4} {:>4} {:>4} {:>7.1} {:>8.1} {:>6.1}%",
                t.name,
                s.played,
                s.won,
                s.drawn,
                s.lost,
                s.gf,
                s.ga,
                s.points,
                t.sample_elo,
                t.avg_points,
                t.title_odds * 100.0
            );
        }
        println!("(P..Pts and Elo from season 1; avgPts and title% over all seasons)");
        println!(
            "points Gini {:.3}  Noll-Scully {:.2}  title HHI {:.3}",
            r.points_gini, r.noll_scully, r.title_hhi
        );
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
