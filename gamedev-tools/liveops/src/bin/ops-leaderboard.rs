//! ops-leaderboard: leaderboard anomaly detection (robust z, impossible rates, jumps).

use clap::{Parser, Subcommand};
use gdt_liveops::cli::{finish, print_json, write_out, Outcome};
use gdt_liveops::common::read_file;
use gdt_liveops::leaderboard::{detect, generate, parse_csv, DetectParams};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-leaderboard",
    version,
    about = "Flag suspicious leaderboard entries, or generate a seeded board with planted cheaters"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan a CSV: player,score,seconds_played[,prev_score,prev_seconds_played]
    Scan {
        board: PathBuf,
        /// Highest legitimately achievable score per second played.
        #[arg(long, default_value_t = 50.0)]
        max_rate: f64,
        #[arg(long, default_value_t = 3.5)]
        z: f64,
        /// Score multiplier between snapshots considered a sudden jump.
        #[arg(long, default_value_t = 5.0)]
        jump_ratio: f64,
        /// ...when it happens within this many seconds of play.
        #[arg(long, default_value_t = 36_000.0)]
        jump_window: f64,
        /// Exit 1 on "high" flags only (default) or on any flag ("medium").
        #[arg(long, default_value = "high", value_parser = ["high", "medium"])]
        fail_on: String,
        #[arg(long)]
        json: bool,
    },
    /// Generate a CSV board with N players, K planted cheaters.
    Gen {
        #[arg(long, default_value_t = 500)]
        players: usize,
        #[arg(long, default_value_t = 0)]
        cheaters: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    match cli.cmd {
        Cmd::Gen {
            players,
            cheaters,
            seed,
            out,
        } => {
            let text = generate(players, cheaters, seed);
            match out {
                Some(p) => write_out(&p, &text)?,
                None => print!("{text}"),
            }
            Ok(Outcome::Pass)
        }
        Cmd::Scan {
            board,
            max_rate,
            z,
            jump_ratio,
            jump_window,
            fail_on,
            json,
        } => {
            let entries = parse_csv(&read_file(&board)?)?;
            let p = DetectParams {
                max_rate,
                z_threshold: z,
                jump_ratio,
                jump_window_secs: jump_window,
            };
            let r = detect(&entries, &p)?;
            let bad = if fail_on == "high" {
                r.count("high")
            } else {
                r.flagged.len()
            };
            if json {
                print_json(&r)?;
            } else {
                println!(
                    "{} entries, median score {:.0}, median rate {:.2}/s, {} flagged ({} high)",
                    r.entries,
                    r.median_score,
                    r.median_rate,
                    r.flagged.len(),
                    r.count("high")
                );
                for f in &r.flagged {
                    println!(
                        "{:<6} {:<12} {:>12.0}  {}",
                        f.severity.to_uppercase(),
                        f.player,
                        f.score,
                        f.reasons.join("; ")
                    );
                }
                println!("{}", if bad == 0 { "PASS" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(bad == 0))
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
