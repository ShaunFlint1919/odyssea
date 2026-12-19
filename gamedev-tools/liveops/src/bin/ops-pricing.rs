//! ops-pricing: price-localization tier mapper.

use clap::Parser;
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::common::load_toml;
use gdt_liveops::pricing::{map_prices, PricingConfig};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-pricing",
    version,
    about = "Map base prices to localized price points (PPP, charm/step/ladder rounding) and check deviation"
)]
struct Cli {
    config: PathBuf,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let cfg: PricingConfig = load_toml(&cli.config)?;
    let r = map_prices(&cfg)?;
    if cli.json {
        print_json(&r)?;
    } else {
        println!(
            "{:<5} {:>8} {:>12} {:>12} {:>8}",
            "cur", cfg.base_currency, "target", "price", "dev"
        );
        for p in &r.points {
            println!(
                "{:<5} {:>8.2} {:>12.2} {:>12.2} {:>+7.1}%{}{}",
                p.currency,
                p.base,
                p.target,
                p.price,
                p.deviation * 100.0,
                if p.bumped {
                    " (bumped for monotonic tiers)"
                } else {
                    ""
                },
                if p.ok { "" } else { "  <- out of tolerance" }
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
