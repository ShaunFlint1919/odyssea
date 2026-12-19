//! ops-calendar: live-event calendar checker.

use clap::Parser;
use gdt_liveops::calendar::{check, CalendarConfig};
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::common::load_toml;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-calendar",
    version,
    about = "Check a live-event calendar: exclusive overlaps, reward floods, gaps, maintenance conflicts, timezone rollover"
)]
struct Cli {
    calendar: PathBuf,
    /// Treat warnings (rollover hazards) as failures.
    #[arg(long)]
    strict: bool,
    /// Print the prorated per-day reward table.
    #[arg(long)]
    rewards: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let cfg: CalendarConfig = load_toml(&cli.calendar)?;
    let r = check(&cfg)?;
    let ok = r.errors() == 0 && (!cli.strict || r.findings.is_empty());
    if cli.json {
        print_json(&r)?;
    } else {
        println!(
            "{} events, coverage {:.1}% of horizon",
            r.events,
            r.coverage * 100.0
        );
        if cli.rewards {
            for (day, m) in &r.daily_rewards {
                let cells: Vec<String> = m.iter().map(|(c, a)| format!("{c}={a:.0}")).collect();
                println!("  {day}: {}", cells.join(" "));
            }
        }
        for f in &r.findings {
            println!(
                "{:<7} {:<18} {}",
                f.severity.to_uppercase(),
                f.kind,
                f.detail
            );
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(Outcome::from_ok(ok))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
