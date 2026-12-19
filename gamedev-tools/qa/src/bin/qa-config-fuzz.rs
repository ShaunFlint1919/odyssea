use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::config_fuzz;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// JSON config mutator + loader robustness harness.
#[derive(Parser)]
#[command(name = "qa-config-fuzz", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write N single-mutation variants of a JSON config plus manifest.json.
    Gen {
        input: PathBuf,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value_t = 50)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Length of generated huge strings in bytes.
        #[arg(long, default_value_t = 100_000)]
        huge_len: usize,
    },
    /// Run a loader command over every mutant in a manifest. Exit 1 if any crash.
    Run {
        /// Directory containing manifest.json (from `gen`).
        dir: PathBuf,
        /// Loader exit codes that count as graceful (comma separated).
        #[arg(long, default_value = "0,1,2")]
        allowed: String,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long)]
        json: bool,
        /// Loader command; `{}` is replaced by the file path (else appended).
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            input,
            out_dir,
            count,
            seed,
            huge_len,
        } => {
            let doc: serde_json::Value =
                serde_json::from_str(&read_text(&input)?).context("input is not valid JSON")?;
            let mutants = config_fuzz::generate(&doc, count, seed, huge_len);
            let mut manifest = Vec::new();
            for (v, info) in &mutants {
                write_text(&out_dir.join(&info.file), &serde_json::to_string_pretty(v)?)?;
                manifest.push(info);
            }
            write_text(
                &out_dir.join("manifest.json"),
                &serde_json::to_string_pretty(&manifest)?,
            )?;
            println!(
                "wrote {} mutants + manifest.json to {}",
                mutants.len(),
                out_dir.display()
            );
            Ok(true)
        }
        Cmd::Run {
            dir,
            allowed,
            timeout_ms,
            json,
            cmd,
        } => {
            let allowed: Vec<i32> = allowed
                .split(',')
                .map(|s| s.trim().parse::<i32>())
                .collect::<Result<_, _>>()
                .context("--allowed must be comma-separated integers")?;
            let manifest: Vec<serde_json::Value> =
                serde_json::from_str(&read_text(&dir.join("manifest.json"))?)
                    .context("manifest.json")?;
            let mut crashes = Vec::new();
            let mut outcomes = Vec::new();
            for m in &manifest {
                let file = m["file"].as_str().context("manifest entry without file")?;
                let o = config_fuzz::run_one(
                    &cmd,
                    &dir.join(file),
                    &allowed,
                    Duration::from_millis(timeout_ms),
                )?;
                if o.crashed {
                    crashes.push(serde_json::json!({
                        "file": file, "mutation": m["mutation"], "path": m["path"],
                        "description": m["description"], "exit_code": o.exit_code, "timed_out": o.timed_out
                    }));
                }
                outcomes.push(o);
            }
            if json {
                let v = serde_json::json!({"runs": outcomes.len(), "crashes": crashes});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{} mutants run, {} crash(es)",
                    outcomes.len(),
                    crashes.len()
                );
                for c in &crashes {
                    println!(
                        "  CRASH {} [{} at {}] exit={} {}",
                        c["file"].as_str().unwrap_or(""),
                        c["mutation"].as_str().unwrap_or(""),
                        c["path"].as_str().unwrap_or(""),
                        c["exit_code"],
                        if c["timed_out"] == true {
                            "(timeout)"
                        } else {
                            ""
                        }
                    );
                }
            }
            Ok(crashes.is_empty())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
