//! esp-spectator-delay: broadcast delay planner and anti-ghosting leak check.

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::spectator::{self, Log};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-spectator-delay",
    about = "Spectator delay planner + anti-ghosting check: no hidden information reaches a feed while it is still actionable"
)]
struct Args {
    /// Event log JSON: feeds (name/delay_s/shows), kinds (window_s/until_round_end/public), events.
    #[arg(long, required_unless_present = "generate")]
    log: Option<PathBuf>,
    /// Generate a synthetic log with this many rounds instead.
    #[arg(long)]
    generate: Option<usize>,
    /// Mean round length for generated logs (seconds).
    #[arg(long, default_value_t = 100.0)]
    round_s: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// What-if: use this delay for every feed.
    #[arg(long)]
    delay: Option<f64>,
    /// Required delays are rounded up to a multiple of this (seconds).
    #[arg(long, default_value_t = 5.0)]
    granularity: f64,
    /// Show at most this many leaks in text mode.
    #[arg(long, default_value_t = 10)]
    show: usize,
    /// Save the (generated) log here.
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
        let log: Log = match (&a.log, a.generate) {
            (Some(p), _) => load(p)?,
            (None, Some(r)) => spectator::generate(r, a.round_s, a.seed),
            _ => anyhow::bail!("need --log or --generate"),
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&log)?)?;
        }
        let an = spectator::analyse(&log, a.delay, a.granularity)?;
        let ok = an.leaks.is_empty() && an.issues.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({"ok": ok, "events": log.events.len(), "analysis": an}))?
        } else {
            let mut s = format!("{} events, {} feeds\n", log.events.len(), log.feeds.len());
            for f in &an.feeds {
                s.push_str(&format!(
                    "  {:<18} delay {:>6.1}s  required {:>6.1}s  leaks {:<4} worst {}\n",
                    f.feed,
                    f.delay_s,
                    f.required_delay_s,
                    f.leaks,
                    f.worst_event.as_deref().unwrap_or("-")
                ));
            }
            for l in an.leaks.iter().take(a.show) {
                s.push_str(&format!(
                    "  LEAK {}: {} ({} of {}) shown at {:.1}s, sensitive until {:.1}s ({:.1}s early)\n",
                    l.feed, l.event, l.kind, l.team, l.shown_at, l.harmless_at, l.early_by_s
                ));
            }
            if an.leaks.len() > a.show {
                s.push_str(&format!("  ... {} more leaks\n", an.leaks.len() - a.show));
            }
            for i in &an.issues {
                s.push_str(&format!("ISSUE: {i}\n"));
            }
            s.push_str(&format!(
                "recommended global delay: {:.0}s\n{}\n",
                an.recommended_global_delay_s,
                if ok {
                    "no ghosting risk"
                } else {
                    "GHOSTING RISK"
                }
            ));
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
