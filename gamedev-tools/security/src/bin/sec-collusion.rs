//! sec-collusion: win-trading and soft-teaming detection over match results.
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::collusion::{detect, generate, CollusionParams, Flag, MatchLog};
use gdt_security::common::{finish, read_json, to_json, write_json};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-collusion",
    version,
    about = "Detect collusion in multiplayer matches: win trading (improbable repeated pairings with lopsided/alternating outcomes) and soft-teaming (proximity without damage)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate synthetic matches (deterministic for --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 80)]
        players: usize,
        #[arg(long, default_value_t = 2000)]
        duels: usize,
        #[arg(long, default_value_t = 200)]
        ffa: usize,
        /// Inject a win-trading pair (p001/p002) and a soft-teaming pair (p003/p004)
        #[arg(long)]
        cheats: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Analyze a match log; exit 1 if collusion is flagged
    Detect {
        log: PathBuf,
        /// Significance level for the pairing test
        #[arg(long, default_value_t = 1e-4)]
        alpha: f64,
        #[arg(long, default_value_t = 6)]
        min_meetings: usize,
        /// Flag soft-teaming when damage <= ratio * expected
        #[arg(long, default_value_t = 0.1)]
        damage_ratio: f64,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            players,
            duels,
            ffa,
            cheats,
            out,
        } => {
            if players < 10 {
                bail!("--players must be >= 10");
            }
            let log = generate(seed, players, duels, ffa, cheats);
            write_json(&out, &log)?;
            println!("wrote {} matches to {}", log.matches.len(), out.display());
            Ok(true)
        }
        Cmd::Detect {
            log,
            alpha,
            min_meetings,
            damage_ratio,
            json,
        } => {
            if !(0.0..1.0).contains(&alpha) || min_meetings < 2 {
                bail!("--alpha must be in (0,1) and --min-meetings >= 2");
            }
            let l: MatchLog = read_json(&log)?;
            let p = CollusionParams {
                alpha,
                min_meetings,
                damage_ratio,
                ..CollusionParams::default()
            };
            let flags = detect(&l, &p);
            if json {
                println!(
                    "{}",
                    to_json(&serde_json::json!({ "matches": l.matches.len(), "flags": flags }))
                );
            } else {
                println!("analyzed {} matches", l.matches.len());
                for f in &flags {
                    match f {
                        Flag::WinTrading { a, b, meetings, expected, a_wins, p_pairing, alternation, .. } => println!(
                            "WIN-TRADING {a} vs {b}: met {meetings}x (expected {expected:.2}, p={p_pairing:.1e}), {a} won {a_wins}, alternation {alternation:.2}"
                        ),
                        Flag::SoftTeaming { a, b, shared_matches, proximity_s, damage, expected_damage } => println!(
                            "SOFT-TEAMING {a} + {b}: {shared_matches} shared matches, {proximity_s:.0}s in range, {damage:.0} damage vs {expected_damage:.0} expected"
                        ),
                    }
                }
                println!("{} collusion flags", flags.len());
            }
            Ok(flags.is_empty())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
