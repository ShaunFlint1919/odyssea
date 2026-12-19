use anyhow::{Context, Result};
use clap::Parser;
use gdt_qa::common::{finish, read_text};
use gdt_qa::flaky::{self, FlakyConfig};
use std::path::PathBuf;
use std::process::ExitCode;

/// Flaky-test detector over multiple JUnit XML runs (given oldest first).
///
/// Exit 1 if any test is newly failing, or more tests are flaky than --max-flaky.
#[derive(Parser)]
#[command(name = "qa-flaky", version)]
struct Cli {
    /// JUnit XML files, in chronological order.
    #[arg(required = true, num_args = 2..)]
    runs: Vec<PathBuf>,
    /// Minimum pass/fail flip rate to call a test flaky.
    #[arg(long, default_value_t = 0.3)]
    min_flip_rate: f64,
    /// Suggest quarantine for flaky tests failing at least this often.
    #[arg(long, default_value_t = 0.2)]
    quarantine_fail_rate: f64,
    /// Allowed number of flaky tests before failing.
    #[arg(long, default_value_t = 0)]
    max_flaky: usize,
    #[arg(long)]
    json: bool,
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let mut runs = Vec::new();
    for p in &cli.runs {
        let root =
            flaky::parse_xml(&read_text(p)?).with_context(|| format!("parsing {}", p.display()))?;
        runs.push(flaky::junit_results(&root));
    }
    let cfg = FlakyConfig {
        min_flip_rate: cli.min_flip_rate,
        quarantine_fail_rate: cli.quarantine_fail_rate,
    };
    let stats = flaky::analyze(&runs, &cfg);
    let flaky: Vec<_> = stats.iter().filter(|s| s.flaky).collect();
    let newly: Vec<_> = stats.iter().filter(|s| s.newly_failing).collect();
    let quarantine: Vec<&str> = stats
        .iter()
        .filter(|s| s.quarantine)
        .map(|s| s.test.as_str())
        .collect();
    let pass = newly.is_empty() && flaky.len() <= cli.max_flaky;
    if cli.json {
        let v = serde_json::json!({
            "runs": runs.len(), "tests": stats, "flaky": flaky.len(),
            "newly_failing": newly.iter().map(|s| &s.test).collect::<Vec<_>>(),
            "quarantine": quarantine, "pass": pass
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!("{} runs, {} tests", runs.len(), stats.len());
        println!(
            "{:<40} {:<12} {:>6} {:>6}  flags",
            "test", "history", "flip", "fail"
        );
        for s in stats
            .iter()
            .filter(|s| s.flaky || s.newly_failing || s.fails > 0)
        {
            let mut flags = Vec::new();
            if s.flaky {
                flags.push("FLAKY");
            }
            if s.quarantine {
                flags.push("quarantine");
            }
            if s.newly_failing {
                flags.push("NEWLY-FAILING");
            }
            if !s.flaky && !s.newly_failing {
                flags.push("consistently-failing");
            }
            println!(
                "{:<40} {:<12} {:>5.0}% {:>5.0}%  {}",
                s.test,
                s.history,
                s.flip_rate * 100.0,
                s.fail_rate * 100.0,
                flags.join(",")
            );
        }
        println!(
            "{} flaky (max {}), {} newly failing, {} quarantine suggestion(s)",
            flaky.len(),
            cli.max_flaky,
            newly.len(),
            quarantine.len()
        );
    }
    Ok(pass)
}

fn main() -> ExitCode {
    finish(run())
}
