//! ops-economy: seeded agent-based economy simulation with inflation/sink/affordability checks.

use clap::Parser;
use gdt_liveops::cli::{finish, print_json, write_out, Outcome};
use gdt_liveops::common::load_toml;
use gdt_liveops::economy::{simulate, EconomyConfig};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-economy",
    version,
    about = "Simulate a virtual economy (sources/sinks/converters) with seeded player archetypes"
)]
struct Cli {
    /// Economy TOML.
    config: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write per-day mean stock per currency as CSV.
    #[arg(long)]
    csv: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let cfg: EconomyConfig = load_toml(&cli.config)?;
    let r = simulate(&cfg, cli.seed)?;
    if let Some(path) = &cli.csv {
        let mut text = String::from("day");
        for c in &r.currencies {
            text.push(',');
            text.push_str(&c.name);
        }
        text.push('\n');
        for d in 0..cfg.days as usize {
            text.push_str(&(d + 1).to_string());
            for c in &r.currencies {
                text.push_str(&format!(",{:.2}", c.mean_stock_by_day[d]));
            }
            text.push('\n');
        }
        write_out(path, &text)?;
    }
    if cli.json {
        print_json(&r)?;
    } else {
        println!(
            "{:<10} {:>14} {:>14} {:>7} {:>12} {:>9}  status",
            "currency", "inflow", "outflow", "sink%", "final_mean", "growth/d"
        );
        for c in &r.currencies {
            println!(
                "{:<10} {:>14.0} {:>14.0} {:>6.1}% {:>12.1} {:>8.2}%  {}",
                c.name,
                c.total_inflow,
                c.total_outflow,
                c.sink_ratio * 100.0,
                c.final_mean_stock,
                c.late_daily_growth * 100.0,
                c.status
            );
        }
        println!(
            "{:<16} {:<12} {:>6} {:>6} {:>7} {:>5}",
            "item", "archetype", "p50", "p90", "never", "max"
        );
        let show = |d: Option<u32>| d.map_or("never".to_string(), |d| format!("d{d}"));
        for a in &r.affordability {
            println!(
                "{:<16} {:<12} {:>6} {:>6} {:>6.0}% {:>5}{}",
                a.item,
                a.archetype,
                show(a.p50_day),
                show(a.p90_day),
                a.share_never * 100.0,
                a.max_days,
                if a.ok { "" } else { "  <- too slow" }
            );
        }
        for f in &r.failures {
            println!("FAIL {f}");
        }
        println!(
            "{}",
            if r.failures.is_empty() {
                "PASS"
            } else {
                "FAIL"
            }
        );
    }
    Ok(Outcome::from_ok(r.failures.is_empty()))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
