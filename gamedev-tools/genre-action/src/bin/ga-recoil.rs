//! ga-recoil: recoil-pattern analyzer and seeded generator.
use clap::{Parser, Subcommand};
use gdt_genre_action::common::{load_config, read_text, write_text};
use gdt_genre_action::recoil::{analyze, generate, parse_csv, to_csv, GenConfig};
use std::path::PathBuf;

/// Analyze recoil patterns (CSV `shot,dx,dy`) for spread and controllability,
/// or generate a constrained pattern from a seed.
#[derive(Parser)]
#[command(name = "ga-recoil", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyze a pattern CSV.
    Analyze {
        pattern: PathBuf,
        /// Share of the linear trend the player compensates (0..1).
        #[arg(long, default_value_t = 0.8)]
        compensation: f64,
        /// Fail below this controllability score.
        #[arg(long, default_value_t = 50.0)]
        min_score: f64,
        /// Fail if cumulative horizontal offset exceeds this.
        #[arg(long)]
        max_drift: Option<f64>,
    },
    /// Generate a pattern from a TOML config and seed.
    Generate {
        config: PathBuf,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Output CSV path.
        #[arg(long)]
        out: PathBuf,
    },
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Analyze {
            pattern,
            compensation,
            min_score,
            max_drift,
        } => {
            let p = parse_csv(&read_text(&pattern)?)?;
            let m = analyze(&p, compensation);
            let mut fails = Vec::new();
            if m.controllability < min_score {
                fails.push(format!(
                    "controllability {:.1} < {min_score}",
                    m.controllability
                ));
            }
            if let Some(d) = max_drift {
                if m.max_abs_x > d {
                    fails.push(format!("horizontal offset {:.2} > {d}", m.max_abs_x));
                }
            }
            let ok = fails.is_empty();
            if cli.json {
                gdt_genre_action::print_json(
                    &serde_json::json!({ "metrics": m, "failures": fails, "ok": ok }),
                )?;
            } else {
                println!(
                    "shots {}  climb {:.2}  drift {:+.2}  max |x| {:.2}",
                    m.shots, m.total_climb, m.net_drift, m.max_abs_x
                );
                println!(
                    "residual rms {:.3}  jerk {:.3}  reversals {}  spread r {:.3}",
                    m.residual_rms, m.jerk, m.reversals, m.spread_radius
                );
                println!("controllability {:.1}/100", m.controllability);
                for f in &fails {
                    println!("FAIL: {f}");
                }
                if ok {
                    println!("PASS");
                }
            }
            Ok(ok)
        }
        Cmd::Generate { config, seed, out } => {
            let cfg: GenConfig = load_config(&config)?;
            let (p, attempt) = match generate(&cfg, seed) {
                Ok(v) => v,
                Err(e) => {
                    println!("FAIL: {e}");
                    return Ok(false);
                }
            };
            write_text(&out, &to_csv(&p))?;
            let m = analyze(&p, 1.0);
            if cli.json {
                gdt_genre_action::print_json(
                    &serde_json::json!({ "out": out, "attempt": attempt, "metrics": m, "ok": true }),
                )?;
            } else {
                println!(
                    "wrote {} ({} shots, attempt {attempt}, controllability {:.1})",
                    out.display(),
                    p.len(),
                    m.controllability
                );
            }
            Ok(true)
        }
    }
}

fn main() -> std::process::ExitCode {
    gdt_genre_action::finish(run(Cli::parse()))
}
