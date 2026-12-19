//! ops-remote-config: typed remote-config diff, risk classification and rollout plan.

use clap::Parser;
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::common::{load_json, load_toml};
use gdt_liveops::remote_config::{plan, Rules};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-remote-config",
    version,
    about = "Diff two remote-config environments, classify risk, check kill switches and plan a staged rollout"
)]
struct Cli {
    /// Current (source) environment config, JSON.
    #[arg(long)]
    from: PathBuf,
    /// Proposed (target) environment config, JSON.
    #[arg(long)]
    to: PathBuf,
    /// Rules TOML (risk globs, rollout stages, kill-switch policy).
    #[arg(long)]
    rules: PathBuf,
    #[arg(long)]
    json: bool,
}

fn short(v: &Option<serde_json::Value>) -> String {
    v.as_ref().map_or("-".into(), |v| {
        let s = v.to_string();
        if s.len() > 28 {
            format!("{}...", &s[..25])
        } else {
            s
        }
    })
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let rules: Rules = load_toml(&cli.rules)?;
    let from: serde_json::Value = load_json(&cli.from)?;
    let to: serde_json::Value = load_json(&cli.to)?;
    let p = plan(&from, &to, &rules)?;
    if cli.json {
        print_json(&p)?;
    } else {
        println!(
            "{:<36} {:<13} {:<7} {:>28} -> to",
            "key", "change", "risk", "from"
        );
        for c in &p.changes {
            println!(
                "{:<36} {:<13} {:<7} {:>28} -> {}",
                c.key,
                c.kind,
                format!("{:?}", c.risk).to_lowercase(),
                short(&c.from),
                short(&c.to)
            );
        }
        match p.overall_risk {
            None => println!("no changes"),
            Some(r) => {
                println!("overall risk: {r:?}; rollout plan:");
                for s in &p.stages {
                    println!("  T+{:>3}h  {:>3}% of players", s.start_hour, s.percent);
                }
            }
        }
        for f in &p.failures {
            println!("FAIL {f}");
        }
        println!(
            "{}",
            if p.failures.is_empty() {
                "PASS"
            } else {
                "FAIL"
            }
        );
    }
    Ok(Outcome::from_ok(p.failures.is_empty()))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
