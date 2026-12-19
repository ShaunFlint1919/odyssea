//! pcg-grammar: Tracery-like grammar engine with static validation.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, Outcome};
use gdt_procgen::grammar::{generate, Grammar};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Replacement-grammar engine: `#symbol.modifier#` tags, `[var:#rule#]` saved
/// variables, modifiers capitalize/capitalizeAll/upper/lower/s/plural/a/possessive.
///
/// Exit codes: 0 ok, 1 validation problems (undefined symbols, unknown modifiers,
/// non-terminating recursion) or unmet uniqueness, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-grammar", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Validate a grammar file.
    Check {
        grammar: PathBuf,
        #[arg(long, default_value = "origin")]
        origin: String,
        #[arg(long)]
        json: bool,
    },
    /// Validate, then generate samples.
    Gen {
        grammar: PathBuf,
        #[arg(long, default_value = "origin")]
        origin: String,
        #[arg(short = 'n', long, default_value_t = 10)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Maximum nesting depth during expansion.
        #[arg(long, default_value_t = 64)]
        max_depth: usize,
        /// Re-roll duplicates (fails with exit 1 if impossible).
        #[arg(long)]
        unique: bool,
        #[arg(long, default_value_t = 200)]
        retries: usize,
        /// Emit JSON lines (`{"i":..,"text":..}`) instead of plain text.
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn load(path: &Path) -> Result<Grammar> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let v: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Grammar::from_json(&v)?)
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Check {
            grammar,
            origin,
            json,
        } => {
            let g = load(&grammar)?;
            let v = g.validate(&origin);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "tool": "pcg-grammar", "ok": v.ok(), "symbols": g.symbols().count(), "validation": v
                    }))?
                );
            } else {
                println!("symbols: {}", g.symbols().count());
                for (label, list) in [
                    ("undefined symbol", &v.undefined_symbols),
                    ("unknown modifier", &v.unknown_modifiers),
                    ("non-terminating", &v.non_terminating),
                    ("warning: unreachable", &v.unreachable),
                    ("note: recursive", &v.recursive),
                ] {
                    for s in list {
                        println!("{label}: {s}");
                    }
                }
                println!("{}", if v.ok() { "OK" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(v.ok()))
        }
        Cmd::Gen {
            grammar,
            origin,
            count,
            seed,
            max_depth,
            unique,
            retries,
            json,
            out,
        } => {
            let g = load(&grammar)?;
            let v = g.validate(&origin);
            if !v.ok() {
                eprintln!(
                    "pcg-grammar: grammar invalid: {}",
                    serde_json::to_string(&v)?
                );
                return Ok(Outcome::Fail);
            }
            let samples = match generate(&g, &origin, count, seed, max_depth, unique, retries) {
                Ok(s) => s,
                Err(gdt_procgen::Error::Constraint(m)) => {
                    eprintln!("pcg-grammar: {m}");
                    return Ok(Outcome::Fail);
                }
                Err(e) => return Err(e.into()),
            };
            let mut text = String::new();
            for (i, s) in samples.iter().enumerate() {
                if json {
                    text.push_str(&serde_json::to_string(
                        &serde_json::json!({"i": i, "text": s}),
                    )?);
                } else {
                    text.push_str(s);
                }
                text.push('\n');
            }
            emit(out.as_deref(), &text)?;
            Ok(Outcome::Pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
