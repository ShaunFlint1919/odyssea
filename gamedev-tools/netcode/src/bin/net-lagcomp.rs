//! net-lagcomp: lag-compensation hit-validation tester.
use clap::Parser;
use gdt_netcode::common::{finish, load_toml};
use gdt_netcode::lagcomp::{run, LagConfig};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-lagcomp",
    about = "Server-side rewind hit validation: confirmed-hit rate and shot-behind-cover rate vs latency and rewind limit",
    after_help = "Exit codes: 0 shipped rewind limit meets targets, 1 hit rate too low or too many behind-cover hits, 2 usage or parse error"
)]
struct Args {
    /// Config TOML.
    config: String,
    /// Override the shipped rewind limit (ms).
    #[arg(long)]
    rewind_limit_ms: Option<f64>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let mut cfg: LagConfig = load_toml(&a.config)?;
    if let Some(l) = a.rewind_limit_ms {
        cfg.rewind_limit_ms = l;
    }
    let r = run(&cfg, a.seed)?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "{:>8} {:>8} {:>8} {:>10} {:>10} {:>12}",
            "rtt ms", "rewind", "c-hits", "confirmed", "false miss", "behind cover"
        );
        for c in &r.cells {
            let mark = if (c.rewind_limit_ms - cfg.rewind_limit_ms).abs() < 1e-9 {
                " *"
            } else {
                ""
            };
            println!(
                "{:>8.0} {:>8.0} {:>8} {:>9.1}% {:>9.1}% {:>11.1}%{}",
                c.latency_ms,
                c.rewind_limit_ms,
                c.client_hits,
                c.confirmed_rate * 100.0,
                c.false_miss_rate * 100.0,
                c.behind_cover_rate * 100.0,
                mark
            );
        }
        println!("(* = shipped rewind limit {} ms)", cfg.rewind_limit_ms);
        for v in &r.violations {
            println!("FAIL {v}");
        }
        if r.pass {
            println!("OK");
        }
    }
    Ok(r.pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
