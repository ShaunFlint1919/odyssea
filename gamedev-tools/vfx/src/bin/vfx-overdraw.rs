//! vfx-overdraw: per-pixel overdraw analysis of a simulated effect. Finds the
//! worst frame, writes a heat-map PNG and enforces layer limits.

use anyhow::Result;
use clap::Parser;
use gdt_vfx::effect::EffectDef;
use gdt_vfx::img::save_rgba;
use gdt_vfx::overdraw::{OverdrawMap, OverdrawStats};
use gdt_vfx::particles::Simulation;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-overdraw",
    version,
    about = "Per-pixel overdraw heat-map and layer-limit checks for a particle effect"
)]
struct Cli {
    /// Effect definition (TOML).
    effect: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 30.0)]
    fps: f32,
    /// Layer weight of alpha-blended particles (sorted/blended cost).
    #[arg(long, default_value_t = 2)]
    alpha_weight: u16,
    /// Heat-map PNG of the worst frame.
    #[arg(long)]
    heatmap: Option<PathBuf>,
    /// Heat-map saturation (layers).
    #[arg(long, default_value_t = 16)]
    scale: u32,
    /// "Hot" layer threshold.
    #[arg(long, default_value_t = 8)]
    hot_layers: u32,
    /// Fail if any pixel exceeds this many layers.
    #[arg(long)]
    max_layers: Option<u32>,
    /// Fail if more than this percentage of the screen is hot.
    #[arg(long)]
    max_hot_pct: Option<f32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-overdraw: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn rasterise(sim: &Simulation, map: &mut OverdrawMap, alpha_weight: u16) {
    map.clear();
    sim.visit_splats(|x, y, r, _, additive| {
        map.add_disc_deferred(x, y, r, if additive { 1 } else { alpha_weight })
    });
    map.flush();
}

fn run_cli(cli: Cli) -> Result<u8> {
    anyhow::ensure!(cli.fps > 0.0, "--fps must be > 0");
    let def = EffectDef::load(&cli.effect)?;
    let [w, h] = def.view.resolution;
    let frames = (def.duration * cli.fps).round().max(1.0) as u32;
    let dt = 1.0 / cli.fps;
    let mut map = OverdrawMap::new(w, h);
    // Pass 1: find the frame with the highest mean layers (deterministic).
    let mut sim = Simulation::new(&def, cli.seed)?;
    let (mut worst, mut worst_stats, mut peak_max) = (0u32, OverdrawStats::default(), 0u32);
    for f in 0..frames {
        sim.step(dt);
        rasterise(&sim, &mut map, cli.alpha_weight);
        let s = map.stats(cli.hot_layers);
        peak_max = peak_max.max(s.max_layers);
        if f == 0 || s.mean_layers > worst_stats.mean_layers {
            worst = f;
            worst_stats = s;
        }
    }
    // Pass 2: replay to the worst frame for the heat map.
    if let Some(path) = &cli.heatmap {
        let mut sim = Simulation::new(&def, cli.seed)?;
        for _ in 0..=worst {
            sim.step(dt);
        }
        rasterise(&sim, &mut map, cli.alpha_weight);
        let mut px = Vec::new();
        map.heat_rgba8(cli.scale, &mut px);
        save_rgba(path, w, h, &px)?;
    }
    let mut fails = Vec::new();
    if let Some(m) = cli.max_layers.filter(|&m| peak_max > m) {
        fails.push(format!("peak {peak_max} layers > {m}"));
    }
    if let Some(p) = cli
        .max_hot_pct
        .filter(|&p| worst_stats.hot_fraction * 100.0 > p)
    {
        fails.push(format!(
            "{:.1}% of screen above {} layers > {p}%",
            worst_stats.hot_fraction * 100.0,
            cli.hot_layers
        ));
    }
    let pass = fails.is_empty();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "effect": def.name, "frames": frames, "worst_frame": worst, "worst": worst_stats,
                "peak_layers_any_frame": peak_max, "failures": fails, "pass": pass,
            }))?
        );
    } else {
        println!(
            "overdraw '{}' ({} frames @ {} fps, {}x{})",
            def.name, frames, cli.fps, w, h
        );
        println!(
            "  worst frame {worst}: mean {:.2} layers ({:.2} over covered), coverage {:.1}%, hot(>{}) {:.1}%, max {}",
            worst_stats.mean_layers,
            worst_stats.mean_covered,
            worst_stats.coverage * 100.0,
            cli.hot_layers,
            worst_stats.hot_fraction * 100.0,
            worst_stats.max_layers
        );
        println!("  peak layers on any frame: {peak_max}");
        for f in &fails {
            println!("FAIL {f}");
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
