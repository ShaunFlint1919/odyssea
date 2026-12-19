//! ops-events: telemetry JSONL schema validator and seeded synthetic stream generator.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_liveops::cli::{finish, print_json, write_out, Outcome};
use gdt_liveops::common::{load_toml, parse_iso8601, read_file};
use gdt_liveops::events::{generate, validate, GenParams, Schema, Severity};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-events",
    version,
    about = "Validate telemetry event streams (JSONL) against a schema, or generate a seeded synthetic stream"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a synthetic JSONL event stream (install/session/level/store/purchase).
    Gen {
        #[arg(long, default_value_t = 500)]
        users: usize,
        /// Days of activity to simulate.
        #[arg(long, default_value_t = 35)]
        days: u32,
        /// Installs are spread over this many initial days.
        #[arg(long, default_value_t = 7)]
        install_days: u32,
        /// Start date (ISO-8601, UTC).
        #[arg(long, default_value = "2027-01-01")]
        start: String,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Inject N corrupted events (PII, bad enum, future ts, missing field, bad version).
        #[arg(long, default_value_t = 0)]
        corrupt: usize,
        /// Output file (default: stdout).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Validate a JSONL stream; exit 1 if any event is invalid.
    Validate {
        #[arg(long)]
        schema: PathBuf,
        stream: PathBuf,
        /// Print at most this many issues in text mode.
        #[arg(long, default_value_t = 20)]
        max_issues: usize,
        /// Treat warnings (out-of-order, unknown props) as failures too.
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
    },
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    match cli.cmd {
        Cmd::Gen {
            users,
            days,
            install_days,
            start,
            seed,
            corrupt,
            out,
        } => {
            let start_ts = parse_iso8601(&start)?;
            let text = generate(&GenParams {
                users,
                days,
                install_days,
                start_ts,
                seed,
                corrupt,
            })?;
            match out {
                Some(p) => {
                    write_out(&p, &text).with_context(|| format!("writing {}", p.display()))?;
                    eprintln!("wrote {} events to {}", text.lines().count(), p.display());
                }
                None => print!("{text}"),
            }
            Ok(Outcome::Pass)
        }
        Cmd::Validate {
            schema,
            stream,
            max_issues,
            strict,
            json,
        } => {
            let schema: Schema = load_toml(&schema)?;
            let report = validate(&read_file(&stream)?, &schema);
            let ok = report.passed() && (!strict || report.warnings == 0);
            if json {
                print_json(&report)?;
            } else {
                println!(
                    "lines: {}  valid: {}  invalid: {}  warnings: {}",
                    report.lines, report.valid, report.invalid, report.warnings
                );
                println!("{:<20} {:>8} {:>8}  errors", "event", "count", "invalid");
                for (name, s) in &report.per_event {
                    let errs: Vec<String> = s
                        .errors_by_kind
                        .iter()
                        .map(|(k, n)| format!("{k}={n}"))
                        .collect();
                    println!(
                        "{name:<20} {:>8} {:>8}  {}",
                        s.count,
                        s.invalid,
                        errs.join(" ")
                    );
                }
                for i in report.issues.iter().take(max_issues) {
                    let sev = if i.severity == Severity::Error {
                        "ERROR"
                    } else {
                        "warn "
                    };
                    println!(
                        "{sev} line {}: [{}] {}: {}",
                        i.line, i.event, i.kind, i.detail
                    );
                }
                if report.issues.len() > max_issues {
                    println!("... {} more issues", report.issues.len() - max_issues);
                }
                println!("{}", if ok { "PASS" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(ok))
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
