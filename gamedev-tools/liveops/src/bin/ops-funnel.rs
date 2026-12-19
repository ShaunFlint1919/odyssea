//! ops-funnel: ordered funnel conversion, drop-off and time-between-steps.

use clap::Parser;
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::events::load_events;
use gdt_liveops::funnel::{analyze, check};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-funnel",
    version,
    about = "Ordered funnel analysis over a JSONL event stream"
)]
struct Cli {
    /// JSONL event stream (needs user_id, event, ts).
    stream: PathBuf,
    /// Comma-separated ordered steps, e.g. install,tutorial_complete,store_open,purchase
    #[arg(long, value_delimiter = ',', required = true)]
    steps: Vec<String>,
    /// Steps must complete within this many hours of the first step.
    #[arg(long, default_value_t = 72.0)]
    window_hours: f64,
    /// Fail if overall conversion (first -> last step) is below this rate.
    #[arg(long)]
    min_overall: Option<f64>,
    /// Fail if any step-to-step conversion is below this rate.
    #[arg(long)]
    min_step: Option<f64>,
    /// Seed for the bootstrap confidence interval.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn fmt_secs(s: Option<f64>) -> String {
    match s {
        None => "-".into(),
        Some(s) if s < 120.0 => format!("{s:.0}s"),
        Some(s) if s < 7200.0 => format!("{:.1}m", s / 60.0),
        Some(s) => format!("{:.1}h", s / 3600.0),
    }
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let (events, skipped) = load_events(&cli.stream)?;
    let report = analyze(
        &events,
        &cli.steps,
        (cli.window_hours * 3600.0) as i64,
        cli.seed,
    )?;
    let failures = check(&report, cli.min_overall, cli.min_step);
    if cli.json {
        print_json(
            &serde_json::json!({"report": report, "skipped_lines": skipped, "failures": failures}),
        )?;
    } else {
        println!(
            "{:<22} {:>8} {:>9} {:>9} {:>8} {:>10}",
            "step", "users", "step_conv", "overall", "drop", "median_dt"
        );
        for s in &report.steps {
            println!(
                "{:<22} {:>8} {:>8.1}% {:>8.1}% {:>8} {:>10}",
                s.step,
                s.users,
                s.step_conversion * 100.0,
                s.overall_conversion * 100.0,
                s.drop_off,
                fmt_secs(s.median_secs_from_prev)
            );
        }
        println!(
            "overall conversion {:.2}% (95% CI {:.2}%..{:.2}%), window {}h, skipped lines {skipped}",
            report.overall_conversion * 100.0,
            report.overall_ci.0 * 100.0,
            report.overall_ci.1 * 100.0,
            cli.window_hours
        );
        for f in &failures {
            println!("FAIL {f}");
        }
        println!("{}", if failures.is_empty() { "PASS" } else { "FAIL" });
    }
    Ok(Outcome::from_ok(failures.is_empty()))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
