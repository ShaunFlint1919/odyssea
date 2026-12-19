use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::soak::{self, Thresholds};
use std::path::PathBuf;
use std::process::ExitCode;

/// Soak-test log analyzer: memory-leak slope, frame-time drift, error rate.
#[derive(Parser)]
#[command(name = "qa-soak", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyze a CSV soak log (time_s,mem_mb,frame_ms,errors). Exit 1 on leak/drift/error rate.
    Analyze {
        input: PathBuf,
        #[arg(long, default_value_t = 5.0)]
        max_mem_slope: f64,
        #[arg(long, default_value_t = 0.6)]
        min_r2: f64,
        #[arg(long, default_value_t = 10.0)]
        max_frame_drift: f64,
        #[arg(long, default_value_t = 2.0)]
        max_errors_per_hour: f64,
        #[arg(long, default_value_t = 6)]
        windows: usize,
        #[arg(long)]
        json: bool,
    },
    /// Generate a synthetic soak log for testing.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 4.0)]
        hours: f64,
        #[arg(long, default_value_t = 30.0)]
        interval: f64,
        #[arg(long, default_value_t = 0.0)]
        leak: f64,
        #[arg(long, default_value_t = 0.0)]
        drift: f64,
        #[arg(long, default_value_t = 0.0)]
        errors_per_hour: f64,
        #[arg(long)]
        out: PathBuf,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            hours,
            interval,
            leak,
            drift,
            errors_per_hour,
            out,
        } => {
            write_text(
                &out,
                &soak::synth(seed, hours, interval, leak, drift, errors_per_hour),
            )?;
            println!("wrote {}", out.display());
            Ok(true)
        }
        Cmd::Analyze {
            input,
            max_mem_slope,
            min_r2,
            max_frame_drift,
            max_errors_per_hour,
            windows,
            json,
        } => {
            let samples = soak::parse_csv(&read_text(&input)?)?;
            let th = Thresholds {
                max_mem_slope_mb_per_h: max_mem_slope,
                min_r2,
                max_frame_drift_pct: max_frame_drift,
                max_errors_per_h: max_errors_per_hour,
                windows,
            };
            let r = soak::analyze(&samples, &th);
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("{} samples over {:.2} h", r.samples, r.duration_h);
                println!(
                    "memory: {:+.2} MB/h (r²={:.2}) -> {}",
                    r.mem_slope_mb_per_h,
                    r.mem_r2,
                    if r.leak { "LEAK" } else { "ok" }
                );
                println!(
                    "frame:  {:.2} -> {:.2} ms ({:+.1}%, {:+.3} ms/h) -> {}",
                    r.frame_first_ms,
                    r.frame_last_ms,
                    r.frame_drift_pct,
                    r.frame_slope_ms_per_h,
                    if r.drift { "DRIFT" } else { "ok" }
                );
                let ttfe = r
                    .time_to_first_error_s
                    .map(|t| format!("{t:.0}s"))
                    .unwrap_or_else(|| "none".into());
                println!(
                    "errors: {} total, {:.2}/h, first at {ttfe}",
                    r.total_errors, r.errors_per_h
                );
                println!("window      mem_mb  frame_ms  p99_ms  errors");
                for w in &r.windows {
                    println!(
                        "{:>5.0}-{:<5.0} {:>7.1} {:>9.2} {:>7.2} {:>7}",
                        w.start_s,
                        w.end_s,
                        w.mean_mem_mb,
                        w.mean_frame_ms,
                        w.p99_frame_ms,
                        w.errors
                    );
                }
                for f in &r.findings {
                    println!("FAIL: {f}");
                }
                if r.pass {
                    println!("PASS");
                }
            }
            Ok(r.pass)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
