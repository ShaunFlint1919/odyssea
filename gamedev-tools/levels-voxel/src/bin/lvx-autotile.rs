use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::autotile::{self, Mode, RuleFile};
use gdt_levels_voxel::common::{
    format_issues, parse_json, read_text, save_png, to_json, write_text,
};

/// Bitmask autotiling (wang16 edge masks or blob47 8-neighbour masks) of an IntGrid, with
/// a rule validator (bad keys, conflicts, unreachable and missing masks).
/// Exit codes: 0 ok, 1 rule errors or unmatched cells, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-autotile", version)]
struct Args {
    /// Grid to tile: .txt ASCII (#/./digits) or any level JSON (neutral, Tiled, LDtk).
    grid: Option<PathBuf>,
    /// Rule file (JSON: mode, terrain, default, tiles{mask-key: tile}).
    #[arg(long)]
    rules: Option<PathBuf>,
    /// Write a complete template rule file for this mode (wang16 | blob47) and exit.
    #[arg(long)]
    template: Option<String>,
    /// Terrain value for --template.
    #[arg(long, default_value_t = 1)]
    terrain: u32,
    /// Grid layer name for level JSON inputs.
    #[arg(long)]
    layer: Option<String>,
    /// Out-of-bounds neighbours count as terrain.
    #[arg(long)]
    edge_solid: bool,
    /// Output path (tile grid JSON, or the template with --template).
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Mask preview PNG (3x3 pixels per cell).
    #[arg(long)]
    png: Option<PathBuf>,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    if let Some(t) = &a.template {
        let mode = match t.as_str() {
            "wang16" => Mode::Wang16,
            "blob47" => Mode::Blob47,
            _ => anyhow::bail!("unknown template mode {t:?} (wang16|blob47)"),
        };
        let text = to_json(&autotile::template(mode, a.terrain));
        match &a.out {
            Some(p) => write_text(p, &text)?,
            None => print!("{text}"),
        }
        return Ok(true);
    }
    let Some(rules_path) = &a.rules else {
        anyhow::bail!("--rules is required (or use --template)")
    };
    let rf: RuleFile = parse_json(&read_text(rules_path)?)?;
    let (rules, issues) = autotile::compile(&rf);
    let Some(rules) = rules else {
        if a.json {
            print!(
                "{}",
                to_json(&serde_json::json!({"ok": false, "issues": issues}))
            );
        } else {
            print!("{}", format_issues(&issues));
            println!("FAILED: rule file invalid");
        }
        return Ok(false);
    };
    let Some(grid_path) = &a.grid else {
        if a.json {
            print!(
                "{}",
                to_json(&serde_json::json!({"ok": true, "mode": rules.mode, "issues": issues}))
            );
        } else {
            print!("{}", format_issues(&issues));
            println!(
                "OK: rules valid ({} masks)",
                autotile::valid_masks(rules.mode).len()
            );
        }
        return Ok(true);
    };
    let grid = autotile::load_grid(grid_path, a.layer.as_deref())?;
    let t = autotile::apply(&grid, &rules, a.edge_solid);
    if let Some(p) = &a.out {
        write_text(p, &to_json(&t))?;
    }
    if let Some(p) = &a.png {
        let (w, h, rgb) = autotile::preview_rgb(&t, rules.mode);
        save_png(p, w, h, rgb)?;
    }
    let ok = t.unmatched == 0;
    if a.json {
        print!(
            "{}",
            to_json(
                &serde_json::json!({"ok": ok, "mode": rules.mode, "width": t.width, "height": t.height,
                "terrain_cells": t.terrain_cells, "distinct_masks": t.distinct_masks, "unmatched": t.unmatched, "issues": issues})
            )
        );
    } else {
        print!("{}", format_issues(&issues));
        println!(
            "{}x{}: {} terrain cells, {} distinct masks, {} unmatched",
            t.width, t.height, t.terrain_cells, t.distinct_masks, t.unmatched
        );
        println!("{}", if ok { "OK" } else { "FAILED" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-autotile: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
