//! sec-report-triage: weight, cluster and prioritise player reports; detect brigading.
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::common::{finish, read_json, to_json, write_json};
use gdt_security::triage::{generate, triage, ReportsFile, TriageParams};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-report-triage",
    version,
    about = "Triage player reports: reporter reliability weighting, per-match clustering, mass-report brigading detection, priority queue"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate synthetic reports (deterministic for --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 300)]
        players: usize,
        #[arg(long, default_value_t = 400)]
        matches: usize,
        #[arg(long, default_value_t = 3)]
        cheaters: usize,
        /// Inject a coordinated mass-report brigade
        #[arg(long)]
        brigade: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Build the review queue; exit 1 if brigading was detected
    Triage {
        file: PathBuf,
        /// Show the top N cases
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long, default_value_t = 600)]
        window_s: u64,
        #[arg(long, default_value_t = 5)]
        brigade_min: usize,
        /// Write the full queue as JSON here
        #[arg(long)]
        queue_out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            players,
            matches,
            cheaters,
            brigade,
            out,
        } => {
            if players < 20 || matches == 0 {
                bail!("need --players >= 20 and --matches >= 1");
            }
            let f = generate(seed, players, matches, cheaters, brigade);
            write_json(&out, &f)?;
            println!("wrote {} reports to {}", f.reports.len(), out.display());
            Ok(true)
        }
        Cmd::Triage {
            file,
            top,
            window_s,
            brigade_min,
            queue_out,
            json,
        } => {
            if brigade_min < 2 {
                bail!("--brigade-min must be >= 2");
            }
            let f: ReportsFile = read_json(&file)?;
            let p = TriageParams {
                brigade_window_s: window_s,
                brigade_min,
                ..TriageParams::default()
            };
            let (cases, brigades) = triage(&f, &p);
            if let Some(q) = &queue_out {
                write_json(q, &cases)?;
            }
            if json {
                let shown: Vec<_> = cases.iter().take(top).collect();
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "cases": cases.len(), "queue": shown, "brigades": brigades })
                    )
                );
            } else {
                println!(
                    "{} reports against {} players",
                    f.reports.len(),
                    cases.len()
                );
                println!(
                    "{:>4} {:<10} {:>8} {:>7} {:>9} {:>7}  category",
                    "rank", "accused", "priority", "reports", "reporters", "matches"
                );
                for (i, c) in cases.iter().take(top).enumerate() {
                    println!(
                        "{:>4} {:<10} {:>8.2} {:>7} {:>9} {:>7}  {}{}",
                        i + 1,
                        c.accused,
                        c.priority,
                        c.reports,
                        c.distinct_reporters,
                        c.matches,
                        c.top_category,
                        if c.brigaded_reports > 0 {
                            format!("  ({} brigaded)", c.brigaded_reports)
                        } else {
                            String::new()
                        }
                    );
                }
                for b in &brigades {
                    println!(
                        "BRIGADE against {} at t={}: {} reports, {} [{}]",
                        b.accused,
                        b.start,
                        b.reports,
                        b.reason,
                        b.reporters.join(",")
                    );
                }
                println!("{} brigades detected", brigades.len());
            }
            Ok(brigades.is_empty())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
