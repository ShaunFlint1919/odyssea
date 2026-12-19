//! net-clock: clock sync + jitter buffer simulator.
use clap::Parser;
use gdt_netcode::clock::{simulate, ClockConfig};
use gdt_netcode::common::{finish, LinkProfile};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-clock",
    about = "NTP-style clock offset estimation + fixed vs adaptive jitter buffers per link profile",
    after_help = "Exit codes: 0 every profile within limits, 1 offset error or adaptive late rate too high, 2 usage error"
)]
struct Args {
    /// Link profiles (names or "latency,jitter,loss[,spike]"); repeatable.
    #[arg(long = "link", default_values_t = ["lan".to_string(), "good".to_string(), "wifi".to_string(), "mobile".to_string()])]
    links: Vec<String>,
    #[arg(long, default_value_t = 120.0)]
    duration_s: f64,
    #[arg(long, default_value_t = 20.0)]
    snapshot_rate: f64,
    #[arg(long, default_value_t = 250.0)]
    ping_interval_ms: f64,
    #[arg(long, default_value_t = 37_000.0)]
    true_offset_ms: f64,
    #[arg(long, default_value_t = 40.0)]
    drift_ppm: f64,
    /// Fixed buffer sizes (snapshot intervals) to compare.
    #[arg(long, value_delimiter = ',', default_value = "0,1,2,3")]
    fixed: Vec<u32>,
    /// Late-packet rate the adaptive buffer aims for.
    #[arg(long, default_value_t = 0.01)]
    target_late: f64,
    /// Fail if the adaptive buffer's late rate exceeds this.
    #[arg(long, default_value_t = 0.03)]
    max_late: f64,
    /// Fail if p95 clock offset error exceeds this (ms).
    #[arg(long, default_value_t = 15.0)]
    max_offset_error_ms: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    anyhow::ensure!(
        a.duration_s > 0.0 && a.snapshot_rate > 0.0 && a.ping_interval_ms > 0.0,
        "duration, snapshot rate and ping interval must be positive"
    );
    let cfg = ClockConfig {
        duration_s: a.duration_s,
        snapshot_rate: a.snapshot_rate,
        ping_interval_ms: a.ping_interval_ms,
        true_offset_ms: a.true_offset_ms,
        drift_ppm: a.drift_ppm,
        fixed_buffers: a.fixed.clone(),
        target_late: a.target_late,
        seed: a.seed,
    };
    let mut reports = Vec::new();
    for l in &a.links {
        reports.push(simulate(l, LinkProfile::parse(l)?, &cfg));
    }
    let mut pass = true;
    let mut fails = Vec::new();
    for r in &reports {
        if r.adaptive_late_rate > a.max_late {
            pass = false;
            fails.push(format!(
                "{}: adaptive late rate {:.3} > {}",
                r.profile, r.adaptive_late_rate, a.max_late
            ));
        }
        if r.offset_error_p95_ms > a.max_offset_error_ms {
            pass = false;
            fails.push(format!(
                "{}: p95 offset error {:.2} ms > {}",
                r.profile, r.offset_error_p95_ms, a.max_offset_error_ms
            ));
        }
    }
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "pass": pass, "failures": fails, "profiles": reports
            }))?
        );
    } else {
        for r in &reports {
            println!(
                "[{}] pings {}  offset error p50 {:.2} ms  p95 {:.2} ms",
                r.profile, r.pings, r.offset_error_p50_ms, r.offset_error_p95_ms
            );
            for b in &r.buffers {
                println!(
                    "    {:<10} added latency {:7.1} ms   late {:6.2}%",
                    b.name,
                    b.avg_added_latency_ms,
                    b.late_rate * 100.0
                );
            }
        }
        for f in &fails {
            println!("FAIL {f}");
        }
        if pass {
            println!("OK");
        }
    }
    Ok(pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
