//! ga-zone: battle-royale zone/circle planner.
use clap::Parser;
use gdt_genre_action::common::{load_config, read_text};
use gdt_genre_action::zone::{plan_zones, Plan, Terrain};
use std::path::PathBuf;

/// Generate seeded shrinking circles on an ASCII terrain mask ('.' land,
/// '~' water, '#' cliff) and check centers, nesting and travel feasibility.
#[derive(Parser)]
#[command(name = "ga-zone", version)]
struct Cli {
    /// Terrain mask file.
    #[arg(long)]
    map: PathBuf,
    /// Phase plan (TOML or JSON).
    #[arg(long)]
    plan: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let t = Terrain::parse(&read_text(&cli.map)?)?;
    let p: Plan = load_config(&cli.plan)?;
    let r = plan_zones(&t, &p, cli.seed)?;
    let ok = r.problems.is_empty();
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        println!(
            "map {}x{} cells ({} m/cell), seed {}",
            t.w, t.h, p.cell_m, r.seed
        );
        println!(
            "{:>5} {:>14} {:>8} {:>6} {:>9} {:>9} {:>9} {:>6}",
            "phase", "center", "radius", "land", "avg m", "max m", "stranded", "dmg/s"
        );
        for ph in &r.phases {
            println!(
                "{:>5} {:>14} {:>8.0} {:>5.0}% {:>9.0} {:>9.0} {:>8.0}% {:>6.1}",
                ph.phase,
                format!("({:.1},{:.1})", ph.center.0, ph.center.1),
                ph.radius_m,
                ph.land_fraction * 100.0,
                ph.avg_travel_m,
                ph.max_travel_m,
                ph.stranded_fraction * 100.0,
                ph.damage_per_s
            );
        }
        for pr in &r.problems {
            println!("FAIL: {pr}");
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
