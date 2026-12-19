//! net-relevancy: interest-management strategy simulator.
use clap::Parser;
use gdt_netcode::common::{finish, load_toml};
use gdt_netcode::relevancy::{simulate, Scenario, Strategy};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-relevancy",
    about = "Compare grid / radius / priority-accumulator relevancy: bandwidth per client and starvation",
    after_help = "Exit codes: 0 checked strategy within starvation limit, 1 starvation exceeded, 2 usage or parse error"
)]
struct Args {
    /// Scenario TOML.
    scenario: String,
    /// Strategy whose result decides the exit code (grid|radius|priority).
    #[arg(long, default_value = "priority")]
    check: String,
    /// Override the per-client per-tick update budget.
    #[arg(long)]
    budget: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let mut sc: Scenario = load_toml(&a.scenario)?;
    if let Some(b) = a.budget {
        sc.budget_per_tick = b;
    }
    let check = Strategy::parse(&a.check)?;
    let mut reports = Vec::new();
    for s in Strategy::ALL {
        reports.push(simulate(&sc, s, a.seed)?);
    }
    let pass = reports
        .iter()
        .find(|r| r.strategy == check)
        .is_some_and(|r| r.pass);
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "check": a.check, "pass": pass, "strategies": reports
            }))?
        );
    } else {
        println!(
            "{} entities, {} clients, budget {}/tick, view radius {}",
            sc.entities, sc.clients, sc.budget_per_tick, sc.view_radius
        );
        println!(
            "{:<9} {:>9} {:>10} {:>12} {:>10} {:>9} {:>9} {:>8}",
            "strategy",
            "upd/tick",
            "kbps/cli",
            "egress kbps",
            "max starve",
            "p95 stale",
            "pos err",
            "wasted%"
        );
        for r in &reports {
            println!(
                "{:<9} {:>9.2} {:>10.1} {:>12.1} {:>10} {:>9.1} {:>9.2} {:>8.1}{}",
                format!("{:?}", r.strategy).to_lowercase(),
                r.avg_updates_per_client_tick,
                r.kbps_per_client,
                r.server_egress_kbps,
                r.max_starvation_ticks,
                r.p95_staleness_ticks,
                r.mean_position_error,
                r.wasted_updates_pct,
                if r.pass { "" } else { "  STARVES" }
            );
        }
        println!(
            "{}: '{}' max starvation limit {} ticks",
            if pass { "OK" } else { "FAIL" },
            a.check,
            sc.max_starvation_ticks
        );
    }
    Ok(pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
