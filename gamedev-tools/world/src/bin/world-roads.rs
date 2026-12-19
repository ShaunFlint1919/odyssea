use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::{
    load_gray, parse_json, read_text, save_rgb, terrain_color, write_text, Grid,
};
use gdt_world::roads::{build_network, place_settlements, river_mask, RoadCost, Settlement};
use gdt_world::terrain::{base_heightmap, NoiseKind, TerrainParams};

/// Road/river network generator: rivers by flow accumulation on a heightmap, settlements
/// on flat watered land, roads by slope-weighted A* along an MST with bridges.
/// Exits 1 if any settlement cannot be connected (or too few could be placed).
#[derive(Parser, Debug)]
#[command(name = "world-roads", version)]
struct Args {
    /// Input heightmap PNG (otherwise one is generated from --seed).
    #[arg(long)]
    heightmap: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Size of the generated heightmap.
    #[arg(long, default_value_t = 128)]
    size: usize,
    #[arg(long, default_value_t = 0.35)]
    sea_level: f64,
    /// Flow accumulation (cells drained) needed to form a river.
    #[arg(long, default_value_t = 150.0)]
    river_threshold: f64,
    /// Settlements JSON ([{name,x,y}]); otherwise auto-placed.
    #[arg(long)]
    settlements: Option<PathBuf>,
    /// Number of auto-placed settlements.
    #[arg(long, default_value_t = 6)]
    towns: usize,
    #[arg(long, default_value_t = 20.0)]
    spacing: f64,
    #[arg(long, default_value_t = 48.0)]
    vertical_scale: f64,
    /// Roads cannot climb steeper than this (degrees).
    #[arg(long, default_value_t = 35.0)]
    max_slope: f64,
    #[arg(long, default_value_t = 4.0)]
    slope_weight: f64,
    #[arg(long, default_value_t = 8.0)]
    bridge_cost: f64,
    /// Network JSON output.
    #[arg(long = "out-json")]
    out_json: Option<PathBuf>,
    /// Preview PNG output.
    #[arg(long)]
    preview: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let h = match &a.heightmap {
        Some(p) => load_gray(p)?,
        None => base_heightmap(&TerrainParams {
            width: a.size,
            height: a.size,
            seed: a.seed,
            scale: a.size as f64 / 2.5,
            kind: NoiseKind::Mixed,
            ..Default::default()
        }),
    };
    anyhow::ensure!(h.w >= 8 && h.h >= 8, "heightmap must be at least 8x8");
    let river = river_mask(&h, a.sea_level, a.river_threshold);
    let (towns, wanted) = match &a.settlements {
        Some(p) => {
            let s: Vec<Settlement> = parse_json(&read_text(p)?)?;
            for t in &s {
                anyhow::ensure!(
                    t.x < h.w && t.y < h.h,
                    "settlement '{}' is outside the map",
                    t.name
                );
            }
            let n = s.len();
            (s, n)
        }
        None => (
            place_settlements(&h, &river, a.sea_level, a.towns, a.spacing, a.seed),
            a.towns,
        ),
    };
    let cost = RoadCost {
        vertical_scale: a.vertical_scale,
        max_slope_deg: a.max_slope,
        slope_weight: a.slope_weight,
        bridge_cost: a.bridge_cost,
        reuse_factor: 0.6,
        sea: a.sea_level,
    };
    let net = build_network(&h, river, towns, &cost);
    let mut problems = Vec::new();
    if net.settlements.len() < wanted {
        problems.push(format!(
            "only {} of {wanted} settlements could be placed",
            net.settlements.len()
        ));
    }
    for (x, y) in &net.unreachable {
        problems.push(format!("no road possible between {x} and {y}"));
    }
    for s in &net.settlements {
        if h.data[h.idx(s.x, s.y)] < a.sea_level {
            problems.push(format!("settlement {} is under water", s.name));
        }
    }
    if let Some(p) = &a.preview {
        let mut img = Grid::new(h.w, h.h, [0u8; 3]);
        for i in 0..h.data.len() {
            img.data[i] = if net.road[i] && net.river[i] {
                [90, 60, 30]
            } else if net.road[i] {
                [150, 100, 50]
            } else if net.river[i] {
                [50, 120, 220]
            } else {
                terrain_color(h.data[i], a.sea_level)
            };
        }
        for s in &net.settlements {
            for (dx, dy) in [(0i64, 0i64), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (x, y) = (s.x as i64 + dx, s.y as i64 + dy);
                if img.in_bounds(x, y) {
                    img.set(x as usize, y as usize, [220, 30, 30]);
                }
            }
        }
        save_rgb(p, &img)?;
    }
    if let Some(p) = &a.out_json {
        write_text(p, &serde_json::to_string_pretty(&net)?)?;
    }
    let ok = problems.is_empty();
    let total: usize = net.roads.iter().map(|r| r.length_cells).sum();
    if a.json {
        gdt_world::cli::print_json(&serde_json::json!({ "ok": ok, "problems": problems,
            "settlements": net.settlements, "roads": net.roads.len(), "road_cells": total,
            "river_cells": net.river_cells, "bridges": net.bridges }))?;
    } else {
        println!(
            "{} settlements, {} roads ({} cells), {} river cells, {} bridge cells",
            net.settlements.len(),
            net.roads.len(),
            total,
            net.river_cells,
            net.bridges
        );
        for r in &net.roads {
            println!(
                "  {} -> {}: {} cells, cost {:.1}",
                r.from, r.to, r.length_cells, r.cost
            );
        }
        for pr in &problems {
            println!("FAIL: {pr}");
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
