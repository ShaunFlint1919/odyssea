use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::{load_gray, read_text, write_text};
use gdt_world::scatter::{scatter, ScatterConfig, ScatterInputs};

/// Poisson-disk foliage/prop scatter with density masks, slope/height limits and
/// cross-layer clearance. Exits 1 if a layer places fewer than its `min_count`.
#[derive(Parser, Debug)]
#[command(name = "world-scatter", version)]
struct Args {
    /// Scatter config TOML (width, height, [[layer]] ...).
    config: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Optional heightmap PNG (for slope and height limits), stretched over the world.
    #[arg(long)]
    heightmap: Option<PathBuf>,
    /// World height units per normalised height unit per heightmap pixel.
    #[arg(long, default_value_t = 64.0)]
    vertical_scale: f64,
    /// Instance JSON output.
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Print the per-layer report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let cfg: ScatterConfig = toml::from_str(&read_text(&a.config)?)?;
    let base = a
        .config
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut masks = Vec::new();
    for l in &cfg.layers {
        masks.push(match &l.mask {
            Some(m) => Some(load_gray(&base.join(m))?),
            None => None,
        });
    }
    let hm = match &a.heightmap {
        Some(p) => Some(load_gray(p)?),
        None => None,
    };
    let inputs = ScatterInputs {
        heightmap: hm.as_ref(),
        vertical_scale: a.vertical_scale,
        masks,
    };
    let (instances, reports) = scatter(&cfg, &inputs, a.seed)?;
    if let Some(p) = &a.out {
        // Serialised directly (no intermediate `serde_json::Value`); fields are declared in
        // the sorted key order a `json!` map would print, so the bytes are unchanged.
        #[derive(serde::Serialize)]
        struct Inst<'a> {
            layer: &'a str,
            rotation_deg: f64,
            scale: f64,
            x: f64,
            y: f64,
        }
        #[derive(serde::Serialize)]
        struct Doc<'a> {
            height: f64,
            instances: Vec<Inst<'a>>,
            seed: u64,
            width: f64,
        }
        let doc = Doc {
            height: cfg.height,
            instances: instances
                .iter()
                .map(|i| Inst {
                    layer: &i.layer,
                    rotation_deg: i.rotation_deg,
                    scale: i.scale,
                    x: i.x,
                    y: i.y,
                })
                .collect(),
            seed: a.seed,
            width: cfg.width,
        };
        write_text(p, &serde_json::to_string_pretty(&doc)?)?;
    }
    let ok = reports.iter().all(|r| r.ok);
    if a.json {
        gdt_world::cli::print_json(
            &serde_json::json!({ "ok": ok, "total": instances.len(), "layers": reports }),
        )?;
    } else {
        println!(
            "{:<12} {:>7} {:>7} {:>6} {:>6} {:>6} {:>6}  status",
            "layer", "cand", "placed", "mask", "slope", "height", "clear"
        );
        for r in &reports {
            println!(
                "{:<12} {:>7} {:>7} {:>6} {:>6} {:>6} {:>6}  {}",
                r.name,
                r.candidates,
                r.placed,
                r.rejected_mask,
                r.rejected_slope,
                r.rejected_height,
                r.rejected_clearance,
                if r.ok {
                    "ok".to_string()
                } else {
                    format!("FAIL (< {})", r.min_count)
                }
            );
        }
        println!("{} instances total", instances.len());
    }
    Ok(ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
