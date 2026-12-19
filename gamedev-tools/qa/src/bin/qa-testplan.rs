use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::testplan;
use std::path::PathBuf;
use std::process::ExitCode;

/// Pairwise (all-pairs) test-matrix generator with exclusion constraints.
#[derive(Parser)]
#[command(name = "qa-testplan", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a pairwise plan from a TOML spec. Exit 1 if coverage < 100% or > --max-cases.
    Gen {
        spec: PathBuf,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Candidate cases evaluated per greedy step.
        #[arg(long, default_value_t = 30)]
        candidates: usize,
        /// Fail if the plan needs more cases than this.
        #[arg(long)]
        max_cases: Option<usize>,
        /// Write the plan as CSV.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Verify that an existing CSV plan covers all feasible pairs and violates no exclusion.
    Verify {
        spec: PathBuf,
        plan: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn report(cov: &testplan::Coverage, json: bool, extra: serde_json::Value) -> Result<()> {
    if json {
        let v = serde_json::json!({"coverage": cov, "extra": extra});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        let valid = cov
            .valid_full_matrix
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into());
        println!(
            "{} cases vs full matrix {} ({} valid): {:.1}x reduction",
            cov.cases,
            cov.full_matrix,
            valid,
            cov.full_matrix as f64 / cov.cases.max(1) as f64
        );
        println!(
            "pair coverage {}/{} = {:.1}%, {} case(s) violating exclusions",
            cov.covered_pairs, cov.feasible_pairs, cov.coverage_pct, cov.invalid_cases
        );
        for m in cov.missing.iter().take(10) {
            println!("  missing pair: {m}");
        }
        if cov.missing.len() > 10 {
            println!("  ... {} more", cov.missing.len() - 10);
        }
    }
    Ok(())
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            spec,
            seed,
            candidates,
            max_cases,
            out,
            json,
        } => {
            let s = testplan::parse_spec(&read_text(&spec)?)?;
            let cases = testplan::generate(&s, seed, candidates);
            let csv = testplan::to_csv(&s, &cases);
            if let Some(p) = &out {
                write_text(p, &csv)?;
            } else if !json {
                print!("{csv}");
            }
            let cov = testplan::coverage(&s, &cases);
            let too_many = max_cases.is_some_and(|m| cases.len() > m);
            report(
                &cov,
                json,
                serde_json::json!({"max_cases": max_cases, "too_many": too_many}),
            )?;
            if too_many && !json {
                println!(
                    "FAIL: {} cases > --max-cases {}",
                    cases.len(),
                    max_cases.unwrap_or(0)
                );
            }
            Ok(cov.coverage_pct >= 100.0 && cov.invalid_cases == 0 && !too_many)
        }
        Cmd::Verify { spec, plan, json } => {
            let s = testplan::parse_spec(&read_text(&spec)?)?;
            let cases = testplan::parse_csv(&s, &read_text(&plan)?)?;
            let cov = testplan::coverage(&s, &cases);
            report(&cov, json, serde_json::Value::Null)?;
            Ok(cov.coverage_pct >= 100.0 && cov.invalid_cases == 0)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
