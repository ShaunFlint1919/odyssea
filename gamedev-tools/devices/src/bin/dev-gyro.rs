//! dev-gyro: gyro aiming filter bench and tuner.

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::gyro::{self, Config, Family, Filter, Trace};
use gdt_devices::io::Table;
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-gyro",
    version,
    about = "Gyro aiming filter bench: jitter vs latency, with grid-search tuning"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum FilterKind {
    None,
    LowPass,
    OneEuro,
}

#[derive(Args)]
struct ChainArgs {
    #[arg(long, value_enum, default_value = "one-euro")]
    filter: FilterKind,
    /// Low-pass cutoff (Hz).
    #[arg(long, default_value_t = 8.0)]
    cutoff: f64,
    /// One-euro minimum cutoff (Hz).
    #[arg(long, default_value_t = 1.0)]
    min_cutoff: f64,
    /// One-euro speed coefficient.
    #[arg(long, default_value_t = 0.01)]
    beta: f64,
    /// One-euro derivative cutoff (Hz).
    #[arg(long, default_value_t = 1.0)]
    d_cutoff: f64,
    /// Tightening threshold (deg/s).
    #[arg(long, default_value_t = 0.0)]
    tighten: f64,
    /// Acceleration gain reached at --accel-hi.
    #[arg(long, default_value_t = 0.0)]
    accel_gain: f64,
    #[arg(long, default_value_t = 50.0)]
    accel_lo: f64,
    #[arg(long, default_value_t = 300.0)]
    accel_hi: f64,
}

impl ChainArgs {
    fn config(&self) -> Config {
        let filter = match self.filter {
            FilterKind::None => Filter::None,
            FilterKind::LowPass => Filter::LowPass {
                cutoff_hz: self.cutoff,
            },
            FilterKind::OneEuro => Filter::OneEuro {
                min_cutoff: self.min_cutoff,
                beta: self.beta,
                d_cutoff: self.d_cutoff,
            },
        };
        Config {
            filter,
            tighten: self.tighten,
            accel_gain: self.accel_gain,
            accel_lo: self.accel_lo,
            accel_hi: self.accel_hi,
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a seeded synthetic gyro trace (t,gx,gy,ix,iy CSV, deg/s).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
        #[arg(long, default_value_t = 500.0)]
        rate: f64,
        /// Sensor noise standard deviation (deg/s).
        #[arg(long, default_value_t = 1.2)]
        noise: f64,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Run one filter chain and check jitter / latency budgets.
    Bench {
        #[arg(short, long)]
        input: PathBuf,
        #[command(flatten)]
        chain: ChainArgs,
        #[arg(long, default_value_t = 0.5)]
        max_jitter: f64,
        #[arg(long, default_value_t = 12.0)]
        max_latency_ms: f64,
        /// Write the filtered trace as CSV.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Grid-search filter parameters under a latency cap.
    Tune {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long, value_enum, default_value = "one-euro")]
        family: Family,
        #[arg(long, default_value_t = 12.0)]
        max_latency_ms: f64,
        /// Fail if no feasible candidate reaches this jitter (dps).
        #[arg(long, default_value_t = 0.5)]
        max_jitter: f64,
        #[arg(long, default_value_t = 5)]
        top: usize,
    },
}

fn load(path: &Path) -> Result<Trace> {
    let t = Table::load(path).with_context(|| format!("loading {}", path.display()))?;
    Ok(Trace {
        t: t.f64_col("t")?,
        gx: t.f64_col("gx")?,
        gy: t.f64_col("gy")?,
        ix: t.f64_col("ix")?,
        iy: t.f64_col("iy")?,
    })
}

#[derive(Serialize)]
struct BenchReport {
    config: Config,
    metrics: gyro::Metrics,
    failures: Vec<String>,
    pass: bool,
}

fn describe(c: &Config) -> String {
    let f = match c.filter {
        Filter::None => "none".to_string(),
        Filter::LowPass { cutoff_hz } => format!("low-pass {cutoff_hz}Hz"),
        Filter::OneEuro {
            min_cutoff,
            beta,
            d_cutoff,
        } => format!("one-euro min {min_cutoff} beta {beta} d {d_cutoff}"),
    };
    format!("{f}, tighten {} dps, accel {}", c.tighten, c.accel_gain)
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            seconds,
            rate,
            noise,
            out,
        } => {
            let tr = gyro::generate(seed, seconds, rate, noise);
            let mut s = String::from("t,gx,gy,ix,iy\n");
            for i in 0..tr.len() {
                let _ = writeln!(
                    s,
                    "{:.4},{:.4},{:.4},{:.4},{:.4}",
                    tr.t[i], tr.gx[i], tr.gy[i], tr.ix[i], tr.iy[i]
                );
            }
            write_optional(Some(&out), &s)?;
            Ok(true)
        }
        Cmd::Bench {
            input,
            chain,
            max_jitter,
            max_latency_ms,
            out,
        } => {
            let tr = load(&input)?;
            let cfg = chain.config();
            let mut bx = vec![0.0; tr.len()];
            let mut by = vec![0.0; tr.len()];
            let metrics = gyro::evaluate(&cfg, &tr, max_latency_ms * 2.0 + 40.0, &mut bx, &mut by)?;
            let mut failures = Vec::new();
            if metrics.jitter_dps > max_jitter {
                failures.push(format!(
                    "jitter {:.3} dps > {max_jitter}",
                    metrics.jitter_dps
                ));
            }
            if metrics.latency_ms > max_latency_ms {
                failures.push(format!(
                    "latency {:.1} ms > {max_latency_ms}",
                    metrics.latency_ms
                ));
            }
            let rep = BenchReport {
                config: cfg,
                metrics,
                pass: failures.is_empty(),
                failures,
            };
            emit(cli.json, &rep, || {
                let m = &rep.metrics;
                format!(
                    "chain: {}\n  jitter {:.3} dps over {} hold samples\n  latency {:.2} ms   tracking RMSE {:.2} dps   score {:.3}\n{}{}\n",
                    describe(&cfg),
                    m.jitter_dps,
                    m.hold_samples,
                    m.latency_ms,
                    m.tracking_rmse_dps,
                    m.score,
                    rep.failures.iter().map(|f| format!("  - {f}\n")).collect::<String>(),
                    verdict(rep.pass)
                )
            })?;
            if let Some(o) = out {
                let mut s = String::from("t,ox,oy\n");
                for i in 0..tr.len() {
                    let _ = writeln!(s, "{:.4},{:.4},{:.4}", tr.t[i], bx[i], by[i]);
                }
                write_optional(Some(&o), &s)?;
            }
            Ok(rep.pass)
        }
        Cmd::Tune {
            input,
            family,
            max_latency_ms,
            max_jitter,
            top,
        } => {
            let tr = load(&input)?;
            let cands = gyro::tune(&tr, family, max_latency_ms, &Config::default())?;
            let best = cands
                .iter()
                .position(|c| c.metrics.jitter_dps <= max_jitter);
            let pass = best.is_some();
            let shown: Vec<_> = cands.iter().take(top).cloned().collect();
            emit(cli.json, &shown, || {
                let mut s = format!(
                    "{} feasible candidates (latency <= {max_latency_ms} ms)\n",
                    cands.len()
                );
                for (i, c) in shown.iter().enumerate() {
                    let _ = writeln!(
                        s,
                        "#{} jitter {:.3} dps  latency {:.2} ms  rmse {:.2}  score {:.3}  [{}]",
                        i + 1,
                        c.metrics.jitter_dps,
                        c.metrics.latency_ms,
                        c.metrics.tracking_rmse_dps,
                        c.metrics.score,
                        describe(&c.config)
                    );
                }
                match best {
                    Some(i) => {
                        let _ = writeln!(
                            s,
                            "recommended: #{} [{}]",
                            i + 1,
                            describe(&cands[i].config)
                        );
                    }
                    None => {
                        let _ = writeln!(s, "no candidate reaches jitter <= {max_jitter} dps within the latency cap");
                    }
                }
                let _ = writeln!(s, "{}", verdict(pass));
                s
            })?;
            Ok(pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
