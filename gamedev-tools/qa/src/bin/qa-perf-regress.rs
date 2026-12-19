use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::perf_regress::{self, RegressConfig};
use std::path::PathBuf;
use std::process::ExitCode;

/// Statistical perf regression detector (Mann–Whitney U, bootstrap CI, Cliff's delta).
#[derive(Parser)]
#[command(name = "qa-perf-regress", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compare two runs ({"metric": [samples]} JSON). Exit 1 on any significant regression.
    Compare {
        base: PathBuf,
        candidate: PathBuf,
        /// Significance level for the one-sided Mann–Whitney test.
        #[arg(long, default_value_t = 0.01)]
        alpha: f64,
        /// Minimum relative median change (%) to flag.
        #[arg(long, default_value_t = 2.0)]
        min_change: f64,
        #[arg(long, default_value_t = 2000)]
        bootstrap: usize,
        #[arg(long, default_value_t = 0.95)]
        confidence: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Metric where larger is better (repeatable), e.g. fps.
        #[arg(long = "higher-is-better")]
        higher_is_better: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Generate a synthetic run file.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 60)]
        samples: usize,
        /// Frame-time slowdown in percent.
        #[arg(long, default_value_t = 0.0)]
        slowdown: f64,
        #[arg(long)]
        out: PathBuf,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            samples,
            slowdown,
            out,
        } => {
            write_text(&out, &perf_regress::synth(seed, samples.max(3), slowdown))?;
            println!("wrote {}", out.display());
            Ok(true)
        }
        Cmd::Compare {
            base,
            candidate,
            alpha,
            min_change,
            bootstrap,
            confidence,
            seed,
            higher_is_better,
            json,
        } => {
            if !(0.0..1.0).contains(&alpha) || !(0.5..1.0).contains(&confidence) || bootstrap == 0 {
                anyhow::bail!("invalid --alpha, --confidence or --bootstrap");
            }
            let a = perf_regress::parse_run(&read_text(&base)?)?;
            let b = perf_regress::parse_run(&read_text(&candidate)?)?;
            let cfg = RegressConfig {
                alpha,
                min_change_pct: min_change,
                bootstrap_iters: bootstrap,
                confidence,
                seed,
                higher_is_better,
            };
            let res = perf_regress::compare(&a, &b, &cfg);
            if res.is_empty() {
                anyhow::bail!("no metrics in common between the two runs");
            }
            let regressions = res.iter().filter(|m| m.verdict == "REGRESSION").count();
            if json {
                let v = serde_json::json!({"metrics": res, "regressions": regressions});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{:<14} {:>10} {:>10} {:>8} {:>22} {:>9} {:>7}  verdict",
                    "metric", "base_med", "cand_med", "change", "median delta CI", "p", "cliff"
                );
                for m in &res {
                    println!(
                        "{:<14} {:>10.3} {:>10.3} {:>+7.2}% [{:>+9.3},{:>+9.3}] {:>9.2e} {:>+7.2}  {} ({})",
                        m.metric,
                        m.median_base,
                        m.median_cand,
                        m.change_pct,
                        m.ci_low,
                        m.ci_high,
                        m.p_value,
                        m.cliffs_delta,
                        m.verdict,
                        m.effect
                    );
                }
                println!("{regressions} regression(s)");
            }
            Ok(regressions == 0)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
