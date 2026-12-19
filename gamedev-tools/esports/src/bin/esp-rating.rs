//! esp-rating: compare Elo, Glicko-2 and a TrueSkill-style team rating on a match history.

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::rating::{self, History, Params};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-rating",
    about = "Elo vs Glicko-2 vs TrueSkill-style ratings: log loss, Brier, accuracy, calibration"
)]
struct Args {
    /// History JSON: {"matches": [{"a": [..], "b": [..], "winner": "a|b|draw", "period": n}]}.
    #[arg(long, required_unless_present = "synthetic")]
    history: Option<PathBuf>,
    /// Generate a synthetic history instead: PLAYERS,TEAM_SIZE,MATCHES.
    #[arg(long, value_delimiter = ',')]
    synthetic: Option<Vec<usize>>,
    /// Matches per rating period for synthetic histories.
    #[arg(long, default_value_t = 50)]
    per_period: usize,
    /// Draw band for synthetic histories.
    #[arg(long, default_value_t = 0.0)]
    draw: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Matches excluded from the metrics while ratings settle.
    #[arg(long, default_value_t = 0)]
    warmup: usize,
    #[arg(long, default_value_t = 10)]
    bins: usize,
    #[arg(long, default_value_t = 24.0)]
    elo_k: f64,
    #[arg(long, default_value_t = 0.5)]
    glicko_tau: f64,
    #[arg(long, default_value_t = 0.5)]
    ts_draw_margin: f64,
    /// Fail (exit 1) if the best system's log loss is above this.
    #[arg(long)]
    max_logloss: Option<f64>,
    /// Fail (exit 1) if the best system's expected calibration error is above this.
    #[arg(long)]
    max_ece: Option<f64>,
    #[arg(long, default_value_t = 5)]
    top: usize,
    /// Save the (synthetic) history here.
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
        let h: History = match (&a.history, &a.synthetic) {
            (Some(p), _) => load(p)?,
            (None, Some(v)) if v.len() == 3 => {
                rating::synthetic(v[0], v[1], v[2], a.per_period, a.draw, a.seed)?
            }
            _ => anyhow::bail!("--synthetic expects PLAYERS,TEAM_SIZE,MATCHES"),
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&h)?)?;
        }
        let mut issues = rating::validate(&h);
        let prm = Params {
            elo_k: a.elo_k,
            glicko_tau: a.glicko_tau,
            ts_draw_margin: a.ts_draw_margin,
            ..Params::default()
        };
        let metrics = if issues.is_empty() {
            rating::evaluate(&h, prm, a.warmup, a.bins.max(1), a.top)?
        } else {
            Vec::new()
        };
        let best = metrics
            .iter()
            .skip(1)
            .min_by(|x, y| x.log_loss.total_cmp(&y.log_loss));
        if let (Some(b), Some(t)) = (best, a.max_logloss) {
            if b.log_loss > t {
                issues.push(format!("best log loss {} ({}) > {t}", b.log_loss, b.system));
            }
        }
        if let (Some(b), Some(t)) = (best, a.max_ece) {
            if b.ece > t {
                issues.push(format!("ECE {} of {} > {t}", b.ece, b.system));
            }
        }
        let ok = issues.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({
                "ok": ok,
                "matches": h.matches.len(),
                "best": best.map(|b| b.system.clone()),
                "systems": metrics,
                "issues": issues,
            }))?
        } else {
            let mut s = format!(
                "{} matches, warmup {}\n{:<10} {:>8} {:>8} {:>8} {:>8} {:>9}\n",
                h.matches.len(),
                a.warmup,
                "system",
                "logloss",
                "brier",
                "acc",
                "ece",
                "spearman"
            );
            for m in &metrics {
                s.push_str(&format!(
                    "{:<10} {:>8.4} {:>8.4} {:>8.3} {:>8.4} {:>9}\n",
                    m.system,
                    m.log_loss,
                    m.brier,
                    m.accuracy,
                    m.ece,
                    m.skill_spearman
                        .map(|r| format!("{r:.3}"))
                        .unwrap_or_else(|| "-".into())
                ));
            }
            if let Some(b) = best {
                s.push_str(&format!(
                    "best: {}\ncalibration ({}):\n",
                    b.system, b.system
                ));
                for k in b.calibration.iter().filter(|k| k.n > 0) {
                    s.push_str(&format!(
                        "  [{:.1},{:.1}) n={:<5} pred {:.3} obs {:.3}\n",
                        k.lo, k.hi, k.n, k.mean_pred, k.observed
                    ));
                }
                s.push_str("top:\n");
                for (p, r) in &b.top {
                    s.push_str(&format!("  {p:<20} {r}\n"));
                }
            }
            for i in &issues {
                s.push_str(&format!("ISSUE: {i}\n"));
            }
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
