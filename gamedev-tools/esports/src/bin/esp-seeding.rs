//! esp-seeding: Monte Carlo seeding-fairness simulator for single-elimination brackets.

use clap::Parser;
use gdt_esports::common::{cli, load, round};
use gdt_esports::seeding::{self, Field, Method};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-seeding",
    about = "Monte Carlo seeding fairness: title/final/top-4 odds per team under standard, random, protected and given seedings"
)]
struct Args {
    /// Field file (JSON/TOML): best_of, final_best_of, protected, [[teams]] name/rating/seed.
    field: PathBuf,
    /// Methods to compare: standard, random, protected, given.
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "standard,random,protected"
    )]
    methods: Vec<String>,
    #[arg(long, default_value_t = 100_000)]
    trials: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Minimum title-probability inversion that counts as a monotonicity violation
    /// (never below 3 standard errors).
    #[arg(long, default_value_t = 0.005)]
    tolerance: f64,
    /// Exit 1 if any compared method has monotonicity violations.
    #[arg(long)]
    check: bool,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let f: Field = load(&a.field)?;
        let methods: Vec<Method> = a
            .methods
            .iter()
            .map(|m| Method::parse(m.trim()))
            .collect::<Result<_, _>>()?;
        let mut reports = Vec::new();
        for &m in &methods {
            let c = seeding::simulate(&f, m, a.trials, a.seed)?;
            reports.push(seeding::report(&f, m, &c, a.trials, a.tolerance)?);
        }
        if let Some(rand) = reports.iter().find(|r| r.method == "random").cloned() {
            for r in reports.iter_mut() {
                let adv = r
                    .teams
                    .iter()
                    .zip(&rand.teams)
                    .map(|(x, y)| (x.p_win - y.p_win).abs())
                    .fold(0.0, f64::max);
                r.max_advantage_vs_random = Some(round(adv, 5));
            }
        }
        let ok = !a.check || reports.iter().all(|r| r.monotonicity_violations.is_empty());
        let text = if a.json {
            cli::json(&serde_json::json!({"ok": ok, "methods": reports}))?
        } else {
            let mut s = String::new();
            for r in &reports {
                s.push_str(&format!(
                    "== {} ({} trials): favourite wins {:.4}, rank correlation {:.3}{}\n",
                    r.method,
                    r.trials,
                    r.p_favourite_wins,
                    r.rank_correlation,
                    r.max_advantage_vs_random
                        .map(|x| format!(", max shift vs random {x:.4}"))
                        .unwrap_or_default()
                ));
                s.push_str(&format!(
                    "  {:<20} {:>7} {:>8} {:>8} {:>8} {:>7}\n",
                    "team", "rating", "p_win", "p_final", "p_top4", "series"
                ));
                for t in &r.teams {
                    s.push_str(&format!(
                        "  {:<20} {:>7} {:>8.4} {:>8.4} {:>8.4} {:>7.3}\n",
                        t.name, t.rating, t.p_win, t.p_final, t.p_top4, t.exp_series_won
                    ));
                }
                for (hi, lo) in &r.monotonicity_violations {
                    s.push_str(&format!(
                        "  VIOLATION: {lo} has a better title chance than stronger {hi}\n"
                    ));
                }
            }
            s.push_str(if ok {
                "seeding OK\n"
            } else {
                "seeding FAILED\n"
            });
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
