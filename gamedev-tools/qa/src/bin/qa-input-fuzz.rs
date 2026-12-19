use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::input_fuzz::{self, GenConfig};
use std::path::PathBuf;
use std::process::ExitCode;

/// Seeded input-sequence fuzzer (JSONL recordings) with a delta-debugging shrinker.
#[derive(Parser)]
#[command(name = "qa-input-fuzz", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate one edge-case-biased input recording.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 600)]
        frames: u32,
        /// Mean events per frame.
        #[arg(long, default_value_t = 0.3)]
        density: f64,
        #[arg(long)]
        out: PathBuf,
    },
    /// Replay a recording on the built-in toy state machine (exit 1 if it fails).
    Run {
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Fuzz many seeds against the toy state machine (exit 1 if any fail).
    Fuzz {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 200)]
        runs: u64,
        #[arg(long, default_value_t = 600)]
        frames: u32,
        /// Directory to save failing recordings into.
        #[arg(long)]
        save_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Minimize a failing recording via delta debugging (ddmin).
    Shrink {
        input: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            frames,
            density,
            out,
        } => {
            let cfg = GenConfig {
                frames,
                density,
                ..GenConfig::default()
            };
            let ev = input_fuzz::generate(seed, &cfg);
            write_text(&out, &input_fuzz::to_jsonl(&ev))?;
            println!(
                "wrote {} events over {frames} frames to {}",
                ev.len(),
                out.display()
            );
            Ok(true)
        }
        Cmd::Run { input, json } => {
            let ev = input_fuzz::parse_jsonl(&read_text(&input)?)?;
            let r = input_fuzz::replay_toy(&ev);
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else if r.ok {
                println!("PASS: {} events replayed, no failure", ev.len());
            } else {
                println!(
                    "FAIL at frame {}: {}",
                    r.failure_frame.unwrap_or(0),
                    r.failure.as_deref().unwrap_or("?")
                );
            }
            Ok(r.ok)
        }
        Cmd::Fuzz {
            seed,
            runs,
            frames,
            save_dir,
            json,
        } => {
            let cfg = GenConfig {
                frames,
                ..GenConfig::default()
            };
            let mut failing = Vec::new();
            for i in 0..runs {
                let s = seed.wrapping_add(i);
                let ev = input_fuzz::generate(s, &cfg);
                let r = input_fuzz::replay_toy(&ev);
                if !r.ok {
                    if let Some(dir) = &save_dir {
                        let p = dir.join(format!("fail_seed_{s}.jsonl"));
                        write_text(&p, &input_fuzz::to_jsonl(&ev))?;
                    }
                    failing.push(serde_json::json!({"seed": s, "events": ev.len(), "frame": r.failure_frame, "failure": r.failure}));
                }
            }
            if json {
                let v = serde_json::json!({"runs": runs, "failing": failing});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("{runs} runs, {} failing", failing.len());
                for f in &failing {
                    println!(
                        "  seed {} -> frame {} ({})",
                        f["seed"], f["frame"], f["failure"]
                    );
                }
            }
            Ok(failing.is_empty())
        }
        Cmd::Shrink { input, out } => {
            let ev = input_fuzz::parse_jsonl(&read_text(&input)?)?;
            let (min, calls) = input_fuzz::shrink_toy(&ev).context("shrink")?;
            write_text(&out, &input_fuzz::to_jsonl(&min))?;
            println!(
                "shrunk {} -> {} events in {calls} predicate calls; wrote {}",
                ev.len(),
                min.len(),
                out.display()
            );
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
