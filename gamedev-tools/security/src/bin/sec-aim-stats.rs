//! sec-aim-stats: aimbot / aim-assist heuristic analyzer over view-angle telemetry.
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::aim::{analyze_player, generate, AimKind, AimParams, AimTrace, PlayerReport};
use gdt_security::common::{finish, read_json, to_json, write_json};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-aim-stats",
    version,
    about = "Aimbot/aim-assist heuristics over view-angle telemetry: reaction floor, Fitts'-law time-to-target, snap velocity, approach regularity, tracking jitter"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate synthetic telemetry (deterministic for a given --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Comma-separated player kinds: human, snapbot, smoothbot
        #[arg(long, default_value = "human,human,human,human")]
        kinds: String,
        #[arg(long, default_value_t = 20)]
        engagements: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// Analyze a telemetry file; exit 1 if any player is flagged
    Analyze {
        file: PathBuf,
        /// Suspicion score threshold in [0,1]
        #[arg(long, default_value_t = 0.5)]
        threshold: f64,
        #[arg(long, default_value_t = 100.0)]
        reaction_floor_ms: f64,
        #[arg(long, default_value_t = 2500.0)]
        snap_limit: f64,
        #[arg(long, default_value_t = 5)]
        min_engagements: usize,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            kinds,
            engagements,
            out,
        } => {
            let ks = kinds
                .split(',')
                .map(|k| {
                    AimKind::parse(k.trim()).ok_or_else(|| anyhow::anyhow!("unknown kind '{k}'"))
                })
                .collect::<Result<Vec<_>>>()?;
            if ks.is_empty() || engagements == 0 {
                bail!("need at least one player and one engagement");
            }
            let t = generate(seed, &ks, engagements);
            write_json(&out, &t)?;
            println!(
                "wrote {} players x {} engagements to {}",
                ks.len(),
                engagements,
                out.display()
            );
            Ok(true)
        }
        Cmd::Analyze {
            file,
            threshold,
            reaction_floor_ms,
            snap_limit,
            min_engagements,
            json,
        } => {
            let t: AimTrace = read_json(&file)?;
            if t.tick_ms <= 0.0 {
                bail!("tick_ms must be positive");
            }
            let p = AimParams {
                threshold,
                reaction_floor_ms,
                snap_limit,
                min_engagements,
                ..AimParams::default()
            };
            let mut reports: Vec<PlayerReport> = t
                .players
                .iter()
                .map(|pl| analyze_player(pl, t.tick_ms, &p))
                .collect();
            reports.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
            let flagged = reports.iter().filter(|r| r.flagged).count();
            if json {
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "threshold": threshold, "flagged": flagged, "players": reports })
                    )
                );
            } else {
                println!(
                    "{:<8} {:>5} {:>6}  verdict  top evidence",
                    "player", "eng", "score"
                );
                for r in &reports {
                    let top = r
                        .components
                        .first()
                        .map(|c| c.explanation.clone())
                        .unwrap_or_default();
                    println!(
                        "{:<8} {:>5} {:>6.3}  {:<7}  {}",
                        r.id,
                        r.engagements,
                        r.score,
                        if r.flagged { "FLAG" } else { "ok" },
                        top
                    );
                    if r.flagged {
                        for c in r.components.iter().filter(|c| c.evidence > 0.3) {
                            println!("{:>24} {:<20} {}", "-", c.name, c.explanation);
                        }
                    }
                }
                println!(
                    "{flagged} of {} players flagged (threshold {threshold})",
                    reports.len()
                );
            }
            Ok(flagged == 0)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
