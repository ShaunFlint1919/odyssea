//! net-reliable: reliable-ordered channel over a simulated lossy link.
use clap::Parser;
use gdt_netcode::common::{finish, LinkProfile};
use gdt_netcode::reliable::{run, ReliableConfig};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-reliable",
    about = "Reliable-ordered channel (acks bitfield, RTT-based resend, AIMD) over a lossy link; verifies in-order exactly-once delivery",
    after_help = "Exit codes: 0 all delivered in order exactly once within limits, 1 verification or latency failure, 2 usage error"
)]
struct Args {
    #[arg(long, default_value_t = 5000)]
    messages: usize,
    #[arg(long, default_value_t = 250.0)]
    msgs_per_sec: f64,
    #[arg(long, default_value_t = 8)]
    min_size: u16,
    #[arg(long, default_value_t = 200)]
    max_size: u16,
    /// Sender tick rate (Hz).
    #[arg(long, default_value_t = 60.0)]
    send_rate: f64,
    /// Virtual-time limit (s).
    #[arg(long, default_value_t = 120.0)]
    duration_s: f64,
    #[arg(long, default_value = "mobile")]
    link: String,
    /// Fail if p99 delivery latency exceeds this (ms).
    #[arg(long)]
    max_p99_ms: Option<f64>,
    /// Smoothed loss rate above which loss is treated as congestion (AIMD decrease).
    #[arg(long, default_value_t = 0.25)]
    loss_tolerance: f64,
    /// Test hook: disable duplicate suppression (the verifier must catch it).
    #[arg(long)]
    break_dedup: bool,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    anyhow::ensure!(
        a.messages > 0 && a.msgs_per_sec > 0.0 && a.send_rate > 0.0,
        "rates and counts must be positive"
    );
    anyhow::ensure!(
        a.min_size <= a.max_size && a.max_size <= 1100,
        "need min_size <= max_size <= 1100"
    );
    let cfg = ReliableConfig {
        messages: a.messages,
        msgs_per_sec: a.msgs_per_sec,
        min_size: a.min_size,
        max_size: a.max_size,
        send_rate_hz: a.send_rate,
        duration_s: a.duration_s,
        link: LinkProfile::parse(&a.link)?,
        seed: a.seed,
        loss_tolerance: a.loss_tolerance,
        break_dedup: a.break_dedup,
    };
    let r = run(&cfg);
    let mut fails = Vec::new();
    if r.delivered != r.messages {
        fails.push(format!(
            "only {}/{} delivered within {} s",
            r.delivered, r.messages, a.duration_s
        ));
    }
    if !r.in_order {
        fails.push("out-of-order delivery".to_string());
    }
    if r.duplicates_delivered > 0 {
        fails.push(format!(
            "{} messages delivered more than once",
            r.duplicates_delivered
        ));
    }
    if r.corrupt > 0 {
        fails.push(format!("{} corrupt message headers", r.corrupt));
    }
    if let Some(m) = a.max_p99_ms {
        if r.latency_p99_ms > m {
            fails.push(format!("p99 latency {:.1} ms > {m} ms", r.latency_p99_ms));
        }
    }
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "pass": fails.is_empty(), "failures": fails, "report": r
            }))?
        );
    } else {
        println!(
            "link {}  messages {}  delivered {}",
            a.link, r.messages, r.delivered
        );
        println!(
            "latency ms: p50 {:.1}  p95 {:.1}  p99 {:.1}  max {:.1}",
            r.latency_p50_ms, r.latency_p95_ms, r.latency_p99_ms, r.latency_max_ms
        );
        println!(
            "packets {}  acks {}  retransmissions {}  loss events {}  overhead {:.3}x",
            r.packets_sent, r.acks_sent, r.retransmissions, r.loss_events, r.overhead_ratio
        );
        println!(
            "final srtt {:.1} ms  cwnd {:.1}",
            r.final_srtt_ms, r.final_cwnd
        );
        for f in &fails {
            println!("FAIL {f}");
        }
        if fails.is_empty() {
            println!("OK: in-order exactly-once delivery verified");
        }
    }
    Ok(fails.is_empty())
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
