//! ga-ttk: shooter weapon TTK/DPS calculator and dominance detector.
use anyhow::bail;
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::ttk::{analyze, Arsenal};
use std::path::PathBuf;

/// Compute time-to-kill per weapon across range bands, sustained DPS, and
/// detect weapons that dominate the arsenal or are strictly obsolete.
#[derive(Parser)]
#[command(name = "ga-ttk", version)]
struct Cli {
    /// Arsenal file (TOML or JSON) with [target] and [[weapons]].
    arsenal: PathBuf,
    /// Comma-separated range bands in metres.
    #[arg(long, default_value = "5,15,30,50,80")]
    ranges: String,
    /// Fraction of hits that are headshots.
    #[arg(long, default_value_t = 0.2)]
    headshot_rate: f64,
    /// Fraction of shots that hit.
    #[arg(long, default_value_t = 1.0)]
    accuracy: f64,
    /// Fail if one weapon wins more than this share of bands.
    #[arg(long, default_value_t = 0.5)]
    max_share: f64,
    /// Do not fail on strictly obsolete weapons.
    #[arg(long)]
    allow_obsolete: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let a: Arsenal = load_config(&cli.arsenal)?;
    a.validate()?;
    let ranges: Vec<f64> = cli
        .ranges
        .split(',')
        .map(|s| s.trim().parse::<f64>())
        .collect::<Result<_, _>>()?;
    if ranges.is_empty() || ranges.iter().any(|r| *r < 0.0) {
        bail!("ranges must be non-negative numbers");
    }
    let r = analyze(&a, &ranges, cli.headshot_rate, cli.accuracy, cli.max_share);
    let ok = r.dominant.is_none() && (cli.allow_obsolete || r.obsolete.is_empty());
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        print!("{:<14}", "weapon \\ m");
        for b in &r.bands {
            print!("{:>8}", b.range);
        }
        println!("{:>10}", "dps@mid");
        for (wi, w) in a.weapons.iter().enumerate() {
            print!("{:<14}", w.name);
            for b in &r.bands {
                match b.ttk[wi].1 {
                    Some(t) => print!(
                        "{:>7.3}{}",
                        t,
                        if b.best.as_deref() == Some(&w.name) {
                            "*"
                        } else {
                            " "
                        }
                    ),
                    None => print!("{:>8}", "-"),
                }
            }
            println!("{:>10.1}", r.dps[wi].1);
        }
        println!("(TTK seconds; * = best in band)");
        for (w, n) in &r.wins {
            println!("  {w}: best in {n}/{} bands", ranges.len());
        }
        for (w, by) in &r.obsolete {
            println!("FAIL: {w} is strictly outclassed by {by} at every range");
        }
        if let Some(d) = &r.dominant {
            println!(
                "FAIL: {d} dominates more than {:.0}% of range bands",
                cli.max_share * 100.0
            );
        }
        if ok {
            println!("PASS");
        }
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    gdt_genre_action::finish(run(Cli::parse()))
}
