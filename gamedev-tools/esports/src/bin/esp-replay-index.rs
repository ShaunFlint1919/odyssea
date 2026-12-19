//! esp-replay-index: replay timeline indexer (fights, highlights, chapters, reel).

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::replay::{self, Params, Stream};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-replay-index",
    about = "Replay indexer: win-probability curve, fights, highlights (multi-kills, wipes, clutches, swings, comebacks), chapters, reel"
)]
struct Args {
    /// Event stream JSON: teams {name: [players]}, duration_s, winner, events [{t, kind, actor, victim, team, name, value}].
    #[arg(long, required_unless_present = "generate")]
    stream: Option<PathBuf>,
    /// Generate a synthetic stream of this many seconds instead.
    #[arg(long)]
    generate: Option<f64>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Highlight reel length budget in seconds.
    #[arg(long, default_value_t = 90.0)]
    reel: f64,
    /// Win-probability change that counts as a swing.
    #[arg(long, default_value_t = 0.15)]
    swing: f64,
    /// Respawn time used for alive tracking (seconds).
    #[arg(long, default_value_t = 25.0)]
    respawn: f64,
    /// Save the (generated) stream here.
    #[arg(long)]
    save: Option<PathBuf>,
    /// Write chapter markers as "HH:MM:SS title" lines to this file.
    #[arg(long)]
    chapters: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn clock(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let s: Stream = match (&a.stream, a.generate) {
            (Some(p), _) => load(p)?,
            (None, Some(d)) => replay::generate(d, a.seed),
            _ => anyhow::bail!("need --stream or --generate"),
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&s)?)?;
        }
        let prm = Params {
            swing_threshold: a.swing,
            respawn_s: a.respawn,
            ..Params::default()
        };
        let ix = replay::index(&s, prm, a.reel)?;
        if let Some(p) = &a.chapters {
            let txt: String = ix
                .chapters
                .iter()
                .map(|c| format!("{} {}\n", clock(c.t), c.title))
                .collect();
            write_file(p, &txt)?;
        }
        let ok = ix.issues.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({"ok": ok, "index": ix}))?
        } else {
            let mut o = format!(
                "{} events, {} fights, {} highlights, reel {:.0}s / {:.0}s\nchapters:\n",
                s.events.len(),
                ix.fights.len(),
                ix.highlights.len(),
                ix.reel_seconds,
                a.reel
            );
            for c in &ix.chapters {
                o.push_str(&format!("  {} {}\n", clock(c.t), c.title));
            }
            o.push_str("reel:\n");
            for h in &ix.reel {
                o.push_str(&format!(
                    "  {} - {}  [{:>6.2}] {} ({})\n",
                    clock(h.t_start),
                    clock(h.t_end),
                    h.score,
                    h.label,
                    h.kind
                ));
            }
            for i in &ix.issues {
                o.push_str(&format!("ISSUE: {i}\n"));
            }
            o.push_str(if ok {
                "stream OK\n"
            } else {
                "stream has issues\n"
            });
            o
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
