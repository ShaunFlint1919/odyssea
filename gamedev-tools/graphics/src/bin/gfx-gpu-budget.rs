//! Estimate VRAM / draw calls / triangles / overdraw per platform tier.

use anyhow::Context;
use clap::Parser;
use gdt_graphics::common::{finish, read_text};
use gdt_graphics::gpu_budget::{default_tiers, evaluate, parse_scene, parse_tiers, Metric};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Estimate a scene's VRAM, draw calls, triangles and overdraw per platform tier",
    long_about = "Reads a scene description JSON (textures, meshes, render_targets, particles) and \
evaluates it against platform tiers (built-in mobile / console / pc-high, or a TOML file with \
[[tier]] tables). Accounts for mip chains, block-compressed formats, per-tier texture LOD bias, \
MSAA, shadow cascades and instancing.\n\n\
Exit codes: 0 within budget, 1 some tier is over budget, 2 usage/IO/parse error."
)]
struct Cli {
    scene: PathBuf,
    /// TOML file with [[tier]] entries (name, width, height, vram_mb, draw_calls, triangles, overdraw, shadow_cascades, texture_lod_bias).
    #[arg(long)]
    tiers: Option<PathBuf>,
    /// Only evaluate these tiers (comma separated).
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn row(name: &str, m: &Metric, unit: &str) {
    println!(
        "    {:<11} {:>14.2} / {:>14.2} {:<3} {:>6.1}% {}",
        name,
        m.value,
        m.budget,
        unit,
        m.pct,
        if m.over { "OVER" } else { "ok" }
    );
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let scene = parse_scene(&read_text(&cli.scene)?, &cli.scene.display().to_string())?;
    let mut tiers = match &cli.tiers {
        Some(p) => parse_tiers(&read_text(p)?, &p.display().to_string())?,
        None => default_tiers(),
    };
    if !cli.only.is_empty() {
        tiers.retain(|t| cli.only.contains(&t.name));
        anyhow::ensure!(!tiers.is_empty(), "no tier matches --only {:?}", cli.only);
    }
    let mut reports = Vec::with_capacity(tiers.len());
    for t in &tiers {
        reports.push(evaluate(&scene, t).with_context(|| format!("tier {}", t.name))?);
    }
    let ok = reports.iter().all(|r| r.ok);
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "tiers": reports}))?
        );
    } else {
        println!("{}:", cli.scene.display());
        for r in &reports {
            println!(
                "  tier {} -> {}",
                r.tier,
                if r.ok { "PASS" } else { "FAIL" }
            );
            row("vram", &r.vram_mb, "MB");
            row("draw calls", &r.draw_calls, "");
            row("triangles", &r.triangles, "");
            row("overdraw", &r.overdraw, "x");
            println!(
                "    breakdown: textures {:.2} MB, meshes {:.2} MB, render targets {:.2} MB",
                r.texture_mb, r.mesh_mb, r.render_target_mb
            );
            for l in &r.top_consumers {
                println!(
                    "      {:<32} {:>10.2} MB",
                    l.name,
                    l.bytes as f64 / (1024.0 * 1024.0)
                );
            }
        }
    }
    Ok(ok)
}
