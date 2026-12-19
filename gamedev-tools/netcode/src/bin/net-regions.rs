//! net-regions: server region planner.
use clap::Parser;
use gdt_netcode::common::{finish, load_json};
use gdt_netcode::regions::{plan, Plan};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-regions",
    about = "Estimate RTTs from player locations to candidate regions and pick a greedy best-k region set for a latency target",
    after_help = "Exit codes: 0 coverage meets min_coverage, 1 coverage too low, 2 usage or parse error"
)]
struct Args {
    /// Plan JSON (players, regions, target_rtt_ms, k, min_coverage).
    plan: String,
    /// Override k.
    #[arg(long)]
    k: Option<usize>,
    /// Override the RTT target (ms).
    #[arg(long)]
    target_rtt_ms: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let mut p: Plan = load_json(&a.plan)?;
    if let Some(k) = a.k {
        p.k = k;
    }
    if let Some(t) = a.target_rtt_ms {
        p.target_rtt_ms = t;
    }
    let r = plan(&p)?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!("target RTT {} ms, k = {}", p.target_rtt_ms, p.k);
        for (i, (id, cov)) in r.greedy_steps.iter().enumerate() {
            println!("  step {}: +{:<16} coverage {:.1}%", i + 1, id, cov * 100.0);
        }
        println!("{:<20} {:<16} {:>8}", "group", "region", "rtt ms");
        for asg in &r.assignments {
            println!(
                "{:<20} {:<16} {:>8.1}{}",
                asg.group,
                asg.region,
                asg.rtt_ms,
                if asg.within_target {
                    ""
                } else {
                    "  over target"
                }
            );
        }
        println!(
            "selected [{}]  coverage {:.1}%  weighted avg RTT {:.1} ms",
            r.selected.join(", "),
            r.coverage * 100.0,
            r.weighted_avg_rtt_ms
        );
        if let Some(o) = r.optimal_coverage {
            println!(
                "exact optimum coverage {:.1}% (greedy gap {:.2} pts)",
                o * 100.0,
                (o - r.coverage) * 100.0
            );
        }
        println!(
            "{}: coverage {:.1}% vs min {:.1}%",
            if r.pass { "OK" } else { "FAIL" },
            r.coverage * 100.0,
            p.min_coverage * 100.0
        );
    }
    Ok(r.pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
