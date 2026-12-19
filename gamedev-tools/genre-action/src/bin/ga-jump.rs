//! ga-jump: platformer jump-arc calculator and level reachability checker.
use anyhow::Context;
use clap::Parser;
use gdt_genre_action::common::{load_config, read_text};
use gdt_genre_action::jump::{arc_stats, reachability, Level, ParamsFile};
use std::path::PathBuf;

/// Compute jump arcs from movement params and check that an ASCII level's
/// goal is reachable. Level tiles: '#' solid, '.' empty, 'S' start, 'G' goal.
#[derive(Parser)]
#[command(name = "ga-jump", version)]
struct Cli {
    /// Movement parameters (TOML with a [movement] table).
    #[arg(long)]
    params: PathBuf,
    /// ASCII level to check (optional; without it only arc stats are printed).
    #[arg(long)]
    level: Option<PathBuf>,
    /// Fail if any standable ledge is unreachable (not just the goal).
    #[arg(long)]
    strict: bool,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let p: ParamsFile = load_config(&cli.params)?;
    p.movement.validate()?;
    let stats = arc_stats(&p.movement);
    let report = match &cli.level {
        Some(path) => {
            let lv = Level::parse(&read_text(path)?)
                .with_context(|| format!("level {}", path.display()))?;
            Some(reachability(&lv, &p.movement)?)
        }
        None => None,
    };
    let ok = report
        .as_ref()
        .is_none_or(|r| r.goal_reachable && (!cli.strict || r.unreachable_ledges.is_empty()));
    if cli.json {
        gdt_genre_action::print_json(
            &serde_json::json!({ "arc": stats, "level": report, "ok": ok }),
        )?;
    } else {
        println!("jump arc (tiles, seconds)");
        println!("  max height      {:.2}", stats.max_height);
        println!("  min height      {:.2}  (tap jump)", stats.min_height);
        println!("  time to apex    {:.3}", stats.time_to_apex);
        println!("  airtime (flat)  {:.3}", stats.airtime_flat);
        println!(
            "  max distance    {:.2}  (+{:.2} coyote)",
            stats.max_distance_flat, stats.coyote_bonus
        );
        if let Some(r) = &report {
            println!(
                "level: {}/{} standable cells reachable, goal {}",
                r.reachable_cells,
                r.standable_cells,
                if r.goal_reachable {
                    "REACHABLE"
                } else {
                    "UNREACHABLE"
                }
            );
            for line in &r.map {
                println!("  {line}");
            }
            println!("  (+ reachable ledge, x unreachable ledge)");
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    gdt_genre_action::finish(run(Cli::parse()))
}
