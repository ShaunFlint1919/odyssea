//! dev-input-latency: input-to-photon latency model and measured-log analyser.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::io::{load_toml, Table};
use gdt_devices::latency::{self, Distribution, Model, Models};
use gdt_devices::stats::histogram_ascii;
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-input-latency",
    version,
    about = "Input-to-photon latency model calculator and log analyser"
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
    /// Monte-Carlo every [[model]] in a TOML and check each p95 against its budget.
    Model {
        #[arg(short, long)]
        models: PathBuf,
        /// Only this model.
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 20000)]
        samples: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Override every model's p95 budget (ms).
        #[arg(long)]
        budget_ms: Option<f64>,
        /// Print a histogram per model.
        #[arg(long)]
        histogram: bool,
    },
    /// Synthesise a measured log (id,input_ms,photon_ms) from a model.
    Gen {
        #[arg(short, long)]
        models: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long, default_value_t = 500)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Analyse a measured timestamp log with MAD outlier rejection.
    Analyze {
        #[arg(short, long)]
        input: PathBuf,
        /// p95 budget (ms).
        #[arg(long, default_value_t = 100.0)]
        budget_ms: f64,
        /// Outlier threshold in scaled MADs.
        #[arg(long, default_value_t = 5.0)]
        mad_k: f64,
    },
}

fn select<'a>(db: &'a Models, name: Option<&str>) -> Result<Vec<&'a Model>> {
    let v: Vec<&Model> = db
        .list
        .iter()
        .filter(|m| name.is_none_or(|n| n == m.name))
        .collect();
    if v.is_empty() {
        bail!("no model matches {name:?}");
    }
    Ok(v)
}

fn dist_text(d: &Distribution, hist: bool) -> String {
    let s = &d.summary;
    let mut t = format!(
        "{}: mean {:.1} ms  p50 {:.1}  p95 {:.1}  p99 {:.1}  [{:.1} .. {:.1}]  budget {}  {}\n",
        d.model,
        s.mean,
        s.p50,
        s.p95,
        s.p99,
        s.min,
        s.max,
        d.budget_ms.map_or("-".into(), |b| format!("{b:.1}")),
        verdict(d.pass)
    );
    for (name, v) in &d.stage_means {
        let bar = "=".repeat((v / s.mean.max(1e-9) * 40.0).round() as usize);
        let _ = writeln!(t, "    {name:<13} {v:>6.2} ms {bar}");
    }
    if hist {
        t.push_str(&histogram_ascii(&d.samples, 12, 40, "ms"));
    }
    t
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Model {
            models,
            name,
            samples,
            seed,
            budget_ms,
            histogram,
        } => {
            let db: Models =
                load_toml(&models).with_context(|| format!("loading {}", models.display()))?;
            let mut out = Vec::new();
            for m in select(&db, name.as_deref())? {
                let mut m = m.clone();
                if budget_ms.is_some() {
                    m.budget_ms = budget_ms;
                }
                out.push(latency::simulate(&m, samples, seed)?);
            }
            let pass = out.iter().all(|d| d.pass);
            emit(cli.json, &out, || {
                out.iter().map(|d| dist_text(d, histogram)).collect()
            })?;
            Ok(pass)
        }
        Cmd::Gen {
            models,
            name,
            count,
            seed,
            out,
        } => {
            let db: Models = load_toml(&models)?;
            let m = select(&db, Some(&name))?[0];
            let rows = latency::generate_log(m, count, seed)?;
            let mut s = String::from("id,input_ms,photon_ms\n");
            for (i, a, b) in rows {
                let _ = writeln!(s, "{i},{a:.3},{b:.3}");
            }
            write_optional(Some(&out), &s)?;
            Ok(true)
        }
        Cmd::Analyze {
            input,
            budget_ms,
            mad_k,
        } => {
            let t = Table::load(&input)?;
            let a = latency::analyze_log(&t.f64_col("input_ms")?, &t.f64_col("photon_ms")?, mad_k)?;
            let pass = a.summary.p95 <= budget_ms;
            #[derive(Serialize)]
            struct Out<'a> {
                analysis: &'a latency::LogAnalysis,
                budget_ms: f64,
                pass: bool,
            }
            emit(
                cli.json,
                &Out {
                    analysis: &a,
                    budget_ms,
                    pass,
                },
                || {
                    let s = &a.summary;
                    format!(
                    "{} rows, {} invalid, {} outliers (median {:.1} ms, MAD {:.2})\n  inliers: mean {:.1}  p50 {:.1}  p95 {:.1}  p99 {:.1}  max {:.1} ms\n{}{} (p95 budget {budget_ms} ms)\n",
                    a.rows,
                    a.invalid,
                    a.outliers,
                    a.median,
                    a.mad,
                    s.mean,
                    s.p50,
                    s.p95,
                    s.p99,
                    s.max,
                    histogram_ascii(&a.inliers, 10, 40, "ms"),
                    verdict(pass)
                )
                },
            )?;
            Ok(pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
