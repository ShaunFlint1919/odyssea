//! pcg-quests: constraint-solved quest generation and quest validation.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, load_doc, Outcome};
use gdt_procgen::quests::{check_quests, generate, validate_templates, Quest, TemplateSet, World};
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate quests from templates + world facts, or validate a quest list.
///
/// Template slot constraints: alive, dead, tag:T, not_tag:T, ne:S, same_loc:S,
/// not_same_loc:S, at:S, faction_eq:S, faction_ne:S, min_danger:N, max_danger:N.
///
/// Exit codes: 0 ok, 1 template/quest problems or unsatisfiable templates, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-quests", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Generate quests.
    Gen {
        #[arg(long)]
        world: PathBuf,
        #[arg(long)]
        templates: PathBuf,
        #[arg(short = 'n', long, default_value_t = 5)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Never reuse an objective target across quests.
        #[arg(long)]
        distinct_targets: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Validate templates and/or a quest list against the world.
    Check {
        #[arg(long)]
        world: PathBuf,
        #[arg(long)]
        templates: Option<PathBuf>,
        /// JSON array of quests (as produced by `gen --json`, or hand-written).
        #[arg(long)]
        quests: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Gen {
            world,
            templates,
            count,
            seed,
            distinct_targets,
            json,
            out,
        } => {
            let w: World = load_doc(&world)?;
            let t: TemplateSet = load_doc(&templates)?;
            let p = validate_templates(&t);
            if !p.is_empty() {
                eprintln!("pcg-quests: invalid templates: {}", p.join("; "));
                return Ok(Outcome::Fail);
            }
            let quests = match generate(&w, &t, count, seed, distinct_targets) {
                Ok(q) => q,
                Err(gdt_procgen::Error::Constraint(m)) => {
                    eprintln!("pcg-quests: {m}");
                    return Ok(Outcome::Fail);
                }
                Err(e) => return Err(e.into()),
            };
            let problems = check_quests(&w, &quests);
            let text = if json {
                serde_json::to_string_pretty(&quests)? + "\n"
            } else {
                let mut s = String::new();
                for q in &quests {
                    s.push_str(&format!("{} [{}] {}\n", q.id, q.objective.kind, q.text));
                }
                s
            };
            emit(out.as_deref(), &text).with_context(|| "writing quests")?;
            for p in &problems {
                eprintln!("problem: {p}");
            }
            Ok(Outcome::from_ok(problems.is_empty()))
        }
        Cmd::Check {
            world,
            templates,
            quests,
            json,
        } => {
            anyhow::ensure!(
                templates.is_some() || quests.is_some(),
                "give --templates and/or --quests"
            );
            let w: World = load_doc(&world)?;
            let mut problems = Vec::new();
            if let Some(t) = templates {
                let t: TemplateSet = load_doc(&t)?;
                problems.extend(validate_templates(&t));
            }
            if let Some(q) = quests {
                let q: Vec<Quest> = load_doc(&q)?;
                problems.extend(check_quests(&w, &q));
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"tool": "pcg-quests", "ok": problems.is_empty(), "problems": problems})
                    )?
                );
            } else {
                for p in &problems {
                    println!("problem: {p}");
                }
                println!("{}", if problems.is_empty() { "OK" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(problems.is_empty()))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
