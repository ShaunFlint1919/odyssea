//! vfx-budget: check effect definitions against per-platform budgets
//! (particles, emitters, texture memory, fill-rate/overdraw).

use anyhow::Result;
use clap::Parser;
use gdt_vfx::budget::{check, estimate, PlatformFile};
use gdt_vfx::effect::EffectDef;
use gdt_vfx::particles::run;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-budget",
    version,
    about = "Validate effects against per-platform particle / texture / overdraw budgets"
)]
struct Cli {
    /// Effect definitions (TOML).
    #[arg(required = true)]
    effects: Vec<PathBuf>,
    /// Platform budget file with [platform.<name>] tables.
    #[arg(long)]
    platforms: PathBuf,
    /// Only check these platforms (default: all).
    #[arg(long = "platform")]
    only: Vec<String>,
    /// Also simulate and use measured peak particles / overdraw.
    #[arg(long)]
    simulate: bool,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 30.0)]
    fps: f32,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-budget: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let pf = PlatformFile::load(&cli.platforms)?;
    for name in &cli.only {
        anyhow::ensure!(pf.platforms.contains_key(name), "unknown platform '{name}'");
    }
    let mut results = Vec::new();
    let mut all_pass = true;
    for path in &cli.effects {
        let def = EffectDef::load(path)?;
        let measured = if cli.simulate {
            let (s, _) = run(&def, cli.seed, cli.fps, def.duration, |_, _| Ok(()))?;
            Some((s.peak_alive as f32, s.peak_overdraw))
        } else {
            None
        };
        for (name, plat) in pf
            .platforms
            .iter()
            .filter(|(n, _)| cli.only.is_empty() || cli.only.contains(n))
        {
            let est = estimate(&def, plat.alpha_cost)?;
            let v = check(&def, &est, plat, measured);
            all_pass &= v.is_empty();
            if !cli.json {
                println!(
                    "{:<6} {:<20} on {:<10} peak {:>7.0} particles, {} emitters, {} KiB tex, overdraw {:.2}x{}",
                    if v.is_empty() { "PASS" } else { "FAIL" },
                    def.name,
                    name,
                    measured.map_or(est.peak_particles, |m| m.0),
                    est.emitters,
                    est.texture_kb,
                    measured.map_or(est.overdraw, |m| m.1),
                    if measured.is_some() { " (simulated)" } else { "" }
                );
                for x in &v {
                    println!("         - {} {:.2} > {:.2}", x.metric, x.value, x.limit);
                }
            }
            results.push(serde_json::json!({
                "effect": def.name, "file": path, "platform": name, "estimate": est,
                "measured": measured.map(|m| serde_json::json!({"peak_particles": m.0, "overdraw": m.1})),
                "violations": v, "pass": v.is_empty(),
            }));
        }
    }
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "results": results, "pass": all_pass })
            )?
        );
    }
    Ok(if all_pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
