//! ops-retention: cohort Day-N retention, ARPDAU/ARPPU and session stats.

use anyhow::anyhow;
use clap::Parser;
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::events::load_events;
use gdt_liveops::retention::{analyze, check, RetentionParams};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-retention",
    version,
    about = "Cohort retention table, ARPDAU and session statistics from a JSONL event stream"
)]
struct Cli {
    stream: PathBuf,
    /// Retention days to compute.
    #[arg(long, value_delimiter = ',', default_value = "1,7,30")]
    days: Vec<u32>,
    /// Event that counts as activity (default: any event).
    #[arg(long)]
    activity_event: Option<String>,
    #[arg(long, default_value = "purchase")]
    revenue_event: String,
    #[arg(long, default_value = "amount_usd")]
    revenue_field: String,
    /// Minimum retention target, DAY=RATE (repeatable), e.g. --min 1=0.35
    #[arg(long = "min", value_parser = parse_min)]
    mins: Vec<(u32, f64)>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn parse_min(s: &str) -> Result<(u32, f64), String> {
    let (d, r) = s.split_once('=').ok_or("expected DAY=RATE")?;
    Ok((
        d.trim().parse().map_err(|_| "bad day")?,
        r.trim().parse().map_err(|_| "bad rate")?,
    ))
}

fn pct(x: Option<f64>) -> String {
    x.map_or("   -  ".into(), |v| format!("{:5.1}%", v * 100.0))
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let (events, skipped) = load_events(&cli.stream)?;
    if events.is_empty() {
        return Err(anyhow!("no parseable events in {}", cli.stream.display()));
    }
    let p = RetentionParams {
        days: cli.days.clone(),
        activity_event: cli.activity_event,
        revenue_event: cli.revenue_event,
        revenue_field: cli.revenue_field,
        seed: cli.seed,
    };
    let r = analyze(&events, &p)?;
    let failures = check(&r, &cli.mins);
    if cli.json {
        print_json(
            &serde_json::json!({"report": r, "skipped_lines": skipped, "failures": failures}),
        )?;
    } else {
        let header: Vec<String> = r
            .days
            .iter()
            .map(|d| format!("{:>6}", format!("D{d}")))
            .collect();
        println!("{:<12} {:>6} {}", "cohort", "users", header.join(" "));
        for c in &r.cohorts {
            let cells: Vec<String> = c.retention.iter().map(|x| pct(*x)).collect();
            println!("{:<12} {:>6} {}", c.install_day, c.users, cells.join(" "));
        }
        let cells: Vec<String> = r.overall.iter().map(|x| pct(*x)).collect();
        println!("{:<12} {:>6} {}", "ALL", r.users, cells.join(" "));
        if let Some((lo, hi)) = r.first_day_ci {
            println!(
                "D{} 95% bootstrap CI: {:.1}%..{:.1}%",
                r.days[0],
                lo * 100.0,
                hi * 100.0
            );
        }
        println!(
            "revenue ${:.2}  payers {} ({:.2}%)  ARPPU ${:.2}  mean ARPDAU ${:.4}",
            r.total_revenue,
            r.payers,
            r.payer_conversion * 100.0,
            r.arppu,
            r.mean_arpdau
        );
        println!(
            "sessions {}  mean {:.0}s  median {:.0}s  sessions/DAU {:.2}  skipped lines {skipped}",
            r.sessions.sessions,
            r.sessions.mean_secs,
            r.sessions.median_secs,
            r.sessions.sessions_per_dau
        );
        for f in &failures {
            println!("FAIL {f}");
        }
        println!("{}", if failures.is_empty() { "PASS" } else { "FAIL" });
    }
    Ok(Outcome::from_ok(failures.is_empty()))
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
