//! dev-haptics: haptic pattern designer, renderer and per-platform validator.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::haptics::{self, Pattern, Platforms, Violation};
use gdt_devices::io::load_toml;
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-haptics",
    version,
    about = "Haptic pattern designer and per-platform validator"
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
    /// Render a pattern TOML to a sampled waveform and show its envelope.
    Render {
        #[arg(short, long)]
        pattern: PathBuf,
        /// Write t_ms,sample,envelope CSV.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Validate a pattern against one or all platforms in a limits TOML.
    Check {
        #[arg(short, long)]
        pattern: PathBuf,
        #[arg(long)]
        platforms: PathBuf,
        /// Platform name (default: all).
        #[arg(long)]
        platform: Option<String>,
    },
    /// Produce the accessibility "reduce haptics" variant and validate it.
    Reduce {
        #[arg(short, long)]
        pattern: PathBuf,
        #[arg(long)]
        platforms: PathBuf,
        #[arg(long)]
        platform: Option<String>,
        /// Intensity scale factor.
        #[arg(long, default_value_t = 0.5)]
        factor: f64,
        /// Cap for continuous event length (ms).
        #[arg(long, default_value_t = 250.0)]
        max_event_ms: f64,
        /// Minimum spacing between kept transients (ms).
        #[arg(long, default_value_t = 80.0)]
        min_gap_ms: f64,
        /// Write the reduced pattern TOML here.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Serialize)]
struct PlatformResult {
    platform: String,
    violations: Vec<Violation>,
    pass: bool,
}

fn load_pattern(path: &Path) -> Result<Pattern> {
    let p: Pattern =
        load_toml(path).with_context(|| format!("loading pattern {}", path.display()))?;
    p.validate()?;
    Ok(p)
}

fn sparkline(env: &[f64], width: usize) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if env.is_empty() {
        return String::new();
    }
    let chunk = env.len().div_ceil(width).max(1);
    env.chunks(chunk)
        .map(|c| {
            let m = c.iter().copied().fold(0.0, f64::max);
            if m <= haptics::ACTIVE_LEVEL {
                ' '
            } else {
                LEVELS[((m.min(1.0) * 7.0).round() as usize).min(7)]
            }
        })
        .collect()
}

fn check_all(p: &Pattern, db: &Platforms, only: Option<&str>) -> Result<Vec<PlatformResult>> {
    let r = haptics::render(p);
    let list: Vec<_> = db
        .list
        .iter()
        .filter(|pl| only.is_none_or(|n| n == pl.name))
        .collect();
    if list.is_empty() {
        bail!("no platform matches {:?}", only);
    }
    Ok(list
        .into_iter()
        .map(|pl| {
            let violations = haptics::check(p, &r, pl);
            PlatformResult {
                platform: pl.name.clone(),
                pass: violations.is_empty(),
                violations,
            }
        })
        .collect())
}

fn results_text(name: &str, res: &[PlatformResult]) -> String {
    let mut s = String::new();
    for r in res {
        let _ = writeln!(
            s,
            "{name} on {}: {} ({} violations)",
            r.platform,
            verdict(r.pass),
            r.violations.len()
        );
        for v in &r.violations {
            let _ = writeln!(s, "  - [{}] @{:.0} ms: {}", v.rule, v.at_ms, v.detail);
        }
    }
    s
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Render { pattern, out } => {
            let p = load_pattern(&pattern)?;
            let r = haptics::render(&p);
            let st = haptics::stats(&p, &r);
            emit(cli.json, &st, || {
                format!(
                    "{}: {} events, {:.0} ms\n  peak {:.2}  rms {:.3}  energy {:.4}  duty {:.0}%  clipped {}\n  |{}|\n",
                    p.name,
                    st.events,
                    st.duration_ms,
                    st.peak,
                    st.rms,
                    st.energy,
                    st.duty * 100.0,
                    st.clipped_samples,
                    sparkline(&r.envelope, 72)
                )
            })?;
            if let Some(o) = out {
                let mut s = String::from("t_ms,sample,envelope\n");
                let dt = 1000.0 / r.sample_rate as f64;
                for (i, (w, e)) in r.wave.iter().zip(&r.envelope).enumerate() {
                    let _ = writeln!(s, "{:.3},{:.5},{:.4}", i as f64 * dt, w, e);
                }
                write_optional(Some(&o), &s)?;
            }
            Ok(st.clipped_samples == 0)
        }
        Cmd::Check {
            pattern,
            platforms,
            platform,
        } => {
            let p = load_pattern(&pattern)?;
            let db: Platforms = load_toml(&platforms)?;
            let res = check_all(&p, &db, platform.as_deref())?;
            let pass = res.iter().all(|r| r.pass);
            emit(cli.json, &res, || results_text(&p.name, &res))?;
            Ok(pass)
        }
        Cmd::Reduce {
            pattern,
            platforms,
            platform,
            factor,
            max_event_ms,
            min_gap_ms,
            out,
        } => {
            if !(0.0..=1.0).contains(&factor) {
                bail!("--factor must be within 0..1");
            }
            let p = load_pattern(&pattern)?;
            let db: Platforms = load_toml(&platforms)?;
            let red = haptics::reduce(&p, factor, max_event_ms, min_gap_ms);
            let before = haptics::stats(&p, &haptics::render(&p));
            let after = haptics::stats(&red, &haptics::render(&red));
            let res = check_all(&red, &db, platform.as_deref())?;
            let pass = res.iter().all(|r| r.pass);
            #[derive(Serialize)]
            struct Out<'a> {
                before: &'a haptics::Stats,
                after: &'a haptics::Stats,
                results: &'a [PlatformResult],
            }
            emit(
                cli.json,
                &Out {
                    before: &before,
                    after: &after,
                    results: &res,
                },
                || {
                    format!(
                        "reduce: events {} → {}, energy {:.4} → {:.4}, duty {:.0}% → {:.0}%\n{}",
                        before.events,
                        after.events,
                        before.energy,
                        after.energy,
                        before.duty * 100.0,
                        after.duty * 100.0,
                        results_text(&red.name, &res)
                    )
                },
            )?;
            write_optional(out.as_deref(), &toml::to_string(&red)?)?;
            Ok(pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
