//! dev-touch-gestures: touch gesture recogniser bench with confusion matrix and tuning.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::gestures::{self, Confusion, Gesture, Thresholds, CLASSES};
use gdt_devices::io::{load_toml, Table};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-touch-gestures",
    version,
    about = "Touch gesture recogniser bench: confusion matrix and threshold tuning"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a seeded labelled touch stream (gid,label,t_ms,finger,phase,x,y).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 40)]
        per_class: usize,
        /// Jitter / ambiguity scale (0 = clean, 1 = realistic, 2 = sloppy).
        #[arg(long, default_value_t = 1.0)]
        noise: f64,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Recognise a labelled stream and check accuracy.
    Eval {
        #[arg(short, long)]
        input: PathBuf,
        /// Thresholds TOML (defaults if omitted).
        #[arg(long)]
        thresholds: Option<PathBuf>,
        #[arg(long, default_value_t = 0.9)]
        min_accuracy: f64,
    },
    /// Grid-search thresholds for best accuracy.
    Tune {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long)]
        thresholds: Option<PathBuf>,
        #[arg(long, default_value_t = 0.9)]
        min_accuracy: f64,
        /// Write tuned thresholds TOML here.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

fn load(path: &Path) -> Result<Vec<Gesture>> {
    let t = Table::load(path).with_context(|| format!("loading {}", path.display()))?;
    Ok(gestures::parse(&t)?)
}

fn thresholds(p: &Option<PathBuf>) -> Result<Thresholds> {
    Ok(match p {
        Some(p) => load_toml(p)?,
        None => Thresholds::default(),
    })
}

fn matrix_text(c: &Confusion) -> String {
    let short = [
        "tap", "dbl", "long", "sw_l", "sw_r", "sw_u", "sw_d", "p_in", "p_out", "unk",
    ];
    let mut s = format!("{:>12}", "actual\\pred");
    for h in short {
        let _ = write!(s, "{h:>6}");
    }
    s.push_str("  recall\n");
    for (r, name) in CLASSES.iter().enumerate().take(9) {
        let _ = write!(s, "{name:>12}");
        for v in c.m[r] {
            let _ = write!(s, "{v:>6}");
        }
        let _ = writeln!(s, "  {:.2}", c.recall(r));
    }
    let _ = write!(s, "{:>12}", "precision");
    for col in 0..9 {
        let _ = write!(s, "{:>6.2}", c.precision(col));
    }
    let _ = writeln!(
        s,
        "\naccuracy {:.3} over {} gestures",
        c.accuracy(),
        c.total()
    );
    s
}

#[derive(Serialize)]
struct EvalReport {
    thresholds: Thresholds,
    accuracy: f64,
    confusion: Confusion,
    pass: bool,
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            per_class,
            noise,
            out,
        } => {
            let gs = gestures::generate(seed, per_class, noise);
            write_optional(Some(&out), &gestures::to_csv(&gs))?;
            Ok(true)
        }
        Cmd::Eval {
            input,
            thresholds: tp,
            min_accuracy,
        } => {
            let gs = load(&input)?;
            let th = thresholds(&tp)?;
            let confusion = gestures::evaluate(&gs, &th);
            let accuracy = confusion.accuracy();
            let rep = EvalReport {
                thresholds: th,
                accuracy,
                pass: accuracy >= min_accuracy,
                confusion,
            };
            emit(cli.json, &rep, || {
                format!(
                    "{}{} (min accuracy {min_accuracy})\n",
                    matrix_text(&rep.confusion),
                    verdict(rep.pass)
                )
            })?;
            Ok(rep.pass)
        }
        Cmd::Tune {
            input,
            thresholds: tp,
            min_accuracy,
            out,
        } => {
            let gs = load(&input)?;
            let base = thresholds(&tp)?;
            let before = gestures::evaluate(&gs, &base).accuracy();
            let (th, acc) = gestures::tune(&gs, &base);
            let pass = acc >= min_accuracy;
            #[derive(Serialize)]
            struct TuneOut {
                before: f64,
                after: f64,
                thresholds: Thresholds,
                pass: bool,
            }
            let rep = TuneOut {
                before,
                after: acc,
                thresholds: th,
                pass,
            };
            emit(cli.json, &rep, || {
                format!(
                    "accuracy {before:.3} → {acc:.3}\n{}{}\n",
                    toml::to_string(&th).unwrap_or_default(),
                    verdict(pass)
                )
            })?;
            write_optional(out.as_deref(), &toml::to_string(&th)?)?;
            Ok(pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
