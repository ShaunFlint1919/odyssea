//! pcg-items: affix-based loot generator with a distribution report.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, load_doc, Outcome};
use gdt_procgen::items::{distribution, generate, validate, ItemDb};
use gdt_procgen::rng::Rng;
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate items from base types + tiered prefix/suffix pools (TOML or JSON).
///
/// Exit codes: 0 ok, 1 database problems or (with --strict) items with unfilled
/// affix slots, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-items", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Validate an item database.
    Check {
        db: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Generate items.
    Gen {
        db: PathBuf,
        #[arg(short = 'n', long, default_value_t = 20)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Minimum item level (inclusive).
        #[arg(long, default_value_t = 1)]
        min_level: u32,
        /// Maximum item level (inclusive).
        #[arg(long, default_value_t = 20)]
        max_level: u32,
        /// Fail if any item has unfilled affix slots.
        #[arg(long)]
        strict: bool,
        /// Print only the distribution report.
        #[arg(long)]
        report: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Check { db, json } => {
            let db: ItemDb = load_doc(&db)?;
            let p = validate(&db);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"tool": "pcg-items", "ok": p.is_empty(), "problems": p})
                    )?
                );
            } else {
                for x in &p {
                    println!("problem: {x}");
                }
                println!("{}", if p.is_empty() { "OK" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(p.is_empty()))
        }
        Cmd::Gen {
            db,
            count,
            seed,
            min_level,
            max_level,
            strict,
            report,
            json,
            out,
        } => {
            anyhow::ensure!(min_level <= max_level, "--min-level must be <= --max-level");
            let db: ItemDb = load_doc(&db)?;
            let p = validate(&db);
            if !p.is_empty() {
                eprintln!("pcg-items: invalid database: {}", p.join("; "));
                return Ok(Outcome::Fail);
            }
            let mut rng = Rng::new(seed);
            let mut scratch = Vec::with_capacity(db.affix.len().max(db.base.len()));
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                let lvl = rng.range_i64(min_level as i64, max_level as i64) as u32;
                match generate(&db, lvl, &mut rng, &mut scratch) {
                    Some(it) => items.push(it),
                    None => {
                        eprintln!("pcg-items: no base item eligible at level {lvl}");
                        return Ok(Outcome::Fail);
                    }
                }
            }
            let dist = distribution(&db, &items);
            let text = if json {
                let v = if report {
                    serde_json::json!({"tool": "pcg-items", "seed": seed, "distribution": dist})
                } else {
                    serde_json::json!({"tool": "pcg-items", "seed": seed, "items": items, "distribution": dist})
                };
                serde_json::to_string_pretty(&v)? + "\n"
            } else {
                let mut s = String::new();
                if !report {
                    for it in &items {
                        let stats: Vec<String> =
                            it.stats.iter().map(|(k, v)| format!("{k}={v}")).collect();
                        s.push_str(&format!(
                            "[{}] L{} {} ({})\n",
                            it.rarity,
                            it.level,
                            it.name,
                            stats.join(", ")
                        ));
                    }
                }
                s.push_str(&format!(
                    "-- {} items, {} with unfilled slots\n",
                    dist.items, dist.unfilled_items
                ));
                for (r, sh) in &dist.rarity {
                    s.push_str(&format!(
                        "rarity {r}: {} ({:.1}% vs {:.1}% expected)\n",
                        sh.count,
                        sh.observed * 100.0,
                        sh.expected * 100.0
                    ));
                }
                for (st, sm) in &dist.stats {
                    s.push_str(&format!(
                        "stat {st}: min {} mean {} max {}\n",
                        sm.min, sm.mean, sm.max
                    ));
                }
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(Outcome::from_ok(!(strict && dist.unfilled_items > 0)))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
