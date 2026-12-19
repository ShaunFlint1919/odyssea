use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::{parse_ascii, read_text};
use gdt_world::spawns::{analyze, Thresholds};

/// Multiplayer spawn-point fairness: path distances (Dijkstra on the grid) from each team's
/// spawns to objectives and enemy spawns, plus territory share. Exits 1 when imbalanced.
///
/// Map legend: '#' wall, '.' floor, '~' slow (cost 3), 'A'..'H' team spawns, 'O' objective.
#[derive(Parser, Debug)]
#[command(name = "world-spawns", version)]
struct Args {
    /// ASCII map file.
    map: PathBuf,
    /// Max relative difference between team mean distances to any objective.
    #[arg(long, default_value_t = 0.10)]
    max_imbalance: f64,
    /// Max relative difference between team territory shares.
    #[arg(long, default_value_t = 0.20)]
    max_territory_imbalance: f64,
    /// Minimum path distance from any spawn to the nearest enemy spawn.
    #[arg(long, default_value_t = 8)]
    min_enemy_distance: u32,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let map = parse_ascii(&read_text(&a.map)?, '#')?;
    let th = Thresholds {
        max_imbalance: a.max_imbalance,
        max_territory_imbalance: a.max_territory_imbalance,
        min_enemy_distance: a.min_enemy_distance,
    };
    let r = analyze(&map, &th)?;
    if a.json {
        gdt_world::cli::print_json(&r)?;
    } else {
        println!(
            "{}: {}x{}, {} objective(s), {} spawn(s)",
            a.map.display(),
            map.w,
            map.h,
            r.objectives.len(),
            r.spawns.len()
        );
        for t in &r.teams {
            let d: Vec<String> = t
                .mean_objective_distance
                .iter()
                .map(|d| format!("{d:.1}"))
                .collect();
            println!(
                "  team {}: {} spawn(s), mean dist to objectives [{}], nearest enemy spawn {}, territory {:.1}%",
                t.team,
                t.spawns,
                d.join(", "),
                t.min_enemy_spawn_distance.map_or("-".into(), |v| v.to_string()),
                t.territory * 100.0
            );
        }
        for (k, imb) in r.objective_imbalance.iter().enumerate() {
            println!("  objective #{k} imbalance {:.1}%", imb * 100.0);
        }
        println!(
            "  territory imbalance {:.1}%",
            r.territory_imbalance * 100.0
        );
        for p in &r.problems {
            println!("FAIL: {p}");
        }
        if r.ok {
            println!("ok");
        }
    }
    Ok(r.ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
