//! pcg-npc: NPC personality + daily schedule generator and conflict checker.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, load_doc, Outcome};
use gdt_procgen::npc::{check, generate, Npc, Town, HOURS};
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate NPCs (trait vectors biased by role) with 24-hour schedules over
/// town locations, honouring opening hours, capacities, shifts and sleep.
///
/// Exit codes: 0 ok, 1 conflicts found / constraints unsatisfiable, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-npc", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Generate NPCs and schedules from a town file (TOML/JSON).
    Gen {
        town: PathBuf,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check a schedules file (JSON `{"npcs": [...]}`) against a town.
    Check {
        town: PathBuf,
        schedules: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Doc {
    npcs: Vec<Npc>,
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Gen {
            town,
            seed,
            json,
            out,
        } => {
            let t: Town = load_doc(&town)?;
            let (npcs, mut fails) = generate(&t, seed);
            fails.extend(check(&t, &npcs));
            let text = if json {
                serde_json::to_string_pretty(&Doc { npcs })? + "\n"
            } else {
                // compact timeline: one column per hour, first letter of location
                let mut s = format!(
                    "{:<14}{:<9}{}\n",
                    "name",
                    "role",
                    (0..HOURS)
                        .map(|h| format!("{}", h % 10))
                        .collect::<String>()
                );
                for n in &npcs {
                    let line: String = n
                        .schedule
                        .iter()
                        .map(|l| {
                            if *l == n.home {
                                '.'
                            } else {
                                l.chars().next().unwrap_or('?')
                            }
                        })
                        .collect();
                    let top = n
                        .traits
                        .iter()
                        .max_by(|a, b| a.1.total_cmp(b.1))
                        .map(|(k, v)| format!("{k}={v}"))
                        .unwrap_or_default();
                    s.push_str(&format!("{:<14}{:<9}{line}  {top}\n", n.name, n.role));
                }
                s
            };
            emit(out.as_deref(), &text)?;
            for f in &fails {
                eprintln!("conflict: {f}");
            }
            Ok(Outcome::from_ok(fails.is_empty()))
        }
        Cmd::Check {
            town,
            schedules,
            json,
        } => {
            let t: Town = load_doc(&town)?;
            let d: Doc = load_doc(&schedules)?;
            let p = check(&t, &d.npcs);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"tool": "pcg-npc", "ok": p.is_empty(), "npcs": d.npcs.len(), "conflicts": p})
                    )?
                );
            } else {
                for x in &p {
                    println!("conflict: {x}");
                }
                println!("{}", if p.is_empty() { "OK" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(p.is_empty()))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
