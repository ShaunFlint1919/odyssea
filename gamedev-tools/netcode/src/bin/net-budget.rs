//! net-budget: bandwidth budget calculator.
use clap::Parser;
use gdt_netcode::budget::{evaluate, BudgetFile};
use gdt_netcode::common::{finish, load_toml};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-budget",
    about = "Compute kbps up/down per client and server egress from tick rate, entities, fields and header overheads; check platform caps",
    after_help = "Caps (kbps down/up): mobile 256/64, console 1024/256, pc 2048/512, or platform=\"custom\".\nExit codes: 0 all scenarios fit, 1 a cap / MTU / egress violation, 2 usage or parse error"
)]
struct Args {
    /// TOML file with one or more [[scenario]] tables.
    file: String,
    /// Only evaluate the scenario with this name.
    #[arg(long)]
    only: Option<String>,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let f: BudgetFile = load_toml(&a.file)?;
    let mut reports = Vec::new();
    for s in &f.scenarios {
        if a.only.as_ref().is_some_and(|o| o != &s.name) {
            continue;
        }
        reports.push(evaluate(s)?);
    }
    anyhow::ensure!(!reports.is_empty(), "no scenario matched");
    let pass = reports.iter().all(|r| r.pass);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    } else {
        println!(
            "{:<20} {:>9} {:>9} {:>9} {:>9} {:>6} {:>10} {:>7} {:>8}",
            "scenario", "down", "cap", "up", "cap", "frags", "srv Mbps", "hdr %", "max ents"
        );
        for r in &reports {
            println!(
                "{:<20} {:>9.1} {:>9.0} {:>9.1} {:>9.0} {:>6} {:>10.2} {:>7.1} {:>8}",
                r.name,
                r.down_kbps,
                r.cap_down_kbps,
                r.up_kbps,
                r.cap_up_kbps,
                r.fragments_per_snapshot,
                r.server_egress_mbps,
                r.header_overhead_pct,
                r.max_entities_within_cap
            );
            for v in &r.violations {
                println!("  FAIL {}: {v}", r.name);
            }
        }
        println!(
            "{}",
            if pass {
                "OK: all scenarios within budget"
            } else {
                "FAIL"
            }
        );
    }
    Ok(pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
