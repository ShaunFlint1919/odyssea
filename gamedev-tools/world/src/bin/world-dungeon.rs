use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::write_text;
use gdt_world::dungeon::{generate, render, DungeonParams};

/// Roguelike dungeon generator: BSP rooms, MST + loop corridors, doors.
/// Connectivity is verified by flood fill; exits 1 if a requirement is not met.
#[derive(Parser, Debug)]
#[command(name = "world-dungeon", version)]
struct Args {
    #[arg(long, default_value_t = 64)]
    width: usize,
    #[arg(long, default_value_t = 40)]
    height: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Minimum BSP leaf size.
    #[arg(long, default_value_t = 10)]
    min_leaf: usize,
    /// Minimum room side length.
    #[arg(long, default_value_t = 4)]
    min_room: usize,
    /// Probability of adding extra loop corridors (0..1).
    #[arg(long, default_value_t = 0.15)]
    loops: f64,
    /// Fail (exit 1) if fewer rooms than this were generated.
    #[arg(long, default_value_t = 2)]
    min_rooms: usize,
    /// Write the ASCII map here (otherwise printed to stdout).
    #[arg(long)]
    ascii: Option<PathBuf>,
    /// Write the JSON description here.
    #[arg(long = "out-json")]
    out_json: Option<PathBuf>,
    /// Print a JSON summary to stdout instead of the map.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    anyhow::ensure!(a.width >= 8 && a.height >= 8, "map must be at least 8x8");
    anyhow::ensure!(a.min_room >= 2, "--min-room must be >= 2");
    anyhow::ensure!((0.0..=1.0).contains(&a.loops), "--loops must be in [0,1]");
    let p = DungeonParams {
        width: a.width,
        height: a.height,
        seed: a.seed,
        min_leaf: a.min_leaf,
        min_room: a.min_room,
        loop_chance: a.loops,
    };
    let d = generate(&p);
    let text = render(&d);
    if let Some(path) = &a.ascii {
        write_text(path, &text)?;
    }
    if let Some(path) = &a.out_json {
        let mut v = serde_json::to_value(&d)?;
        v["ascii"] = serde_json::Value::from(text.lines().collect::<Vec<_>>());
        write_text(path, &serde_json::to_string_pretty(&v)?)?;
    }
    let mut problems = Vec::new();
    if !d.connected {
        problems.push("dungeon is not fully connected".to_string());
    }
    if d.rooms.len() < a.min_rooms {
        problems.push(format!("only {} rooms (< {})", d.rooms.len(), a.min_rooms));
    }
    let ok = problems.is_empty();
    if a.json {
        gdt_world::cli::print_json(&serde_json::json!({
            "ok": ok, "problems": problems, "rooms": d.rooms.len(),
            "corridors": d.corridors.len(), "doors": d.doors.len(), "connected": d.connected,
        }))?;
    } else {
        if a.ascii.is_none() {
            print!("{text}");
        }
        println!(
            "{} rooms, {} corridors ({} loops), {} doors, connected: {}",
            d.rooms.len(),
            d.corridors.len(),
            d.corridors.iter().filter(|c| c.kind == "loop").count(),
            d.doors.len(),
            d.connected
        );
        for pr in &problems {
            println!("FAIL: {pr}");
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
