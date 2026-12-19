use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::biomes::{generate, legend, Biome, ClimateParams};
use gdt_world::common::{save_rgb, write_text, Grid};

/// Whittaker biome classifier: elevation + latitude/altitude temperature + precipitation
/// noise -> biome map PNG and legend with per-biome fractions.
/// Exits 1 if --min-biomes or --max-fraction constraints are violated.
#[derive(Parser, Debug)]
#[command(name = "world-biomes", version)]
struct Args {
    #[arg(long, default_value_t = 256)]
    width: usize,
    #[arg(long, default_value_t = 128)]
    height: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 64.0)]
    scale: f64,
    #[arg(long, default_value_t = 0.4)]
    sea_level: f64,
    /// Sea-level temperature at the equator (°C).
    #[arg(long, default_value_t = 30.0)]
    equator_temp: f64,
    /// Sea-level temperature at the poles (°C).
    #[arg(long, default_value_t = -18.0)]
    pole_temp: f64,
    /// Biome map PNG output.
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Legend JSON output.
    #[arg(long)]
    legend: Option<PathBuf>,
    /// Write an ASCII glyph map here.
    #[arg(long)]
    ascii: Option<PathBuf>,
    /// Fail if fewer distinct biomes than this cover at least 1% each.
    #[arg(long)]
    min_biomes: Option<usize>,
    /// Fail if any single biome covers more than this fraction.
    #[arg(long)]
    max_fraction: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    anyhow::ensure!(
        a.width > 0 && a.height > 0 && a.scale > 0.0,
        "width/height/scale must be positive"
    );
    let p = ClimateParams {
        width: a.width,
        height: a.height,
        seed: a.seed,
        scale: a.scale,
        sea_level: a.sea_level,
        equator_temp: a.equator_temp,
        pole_temp: a.pole_temp,
        ..Default::default()
    };
    let map = generate(&p);
    let leg = legend(&map);
    if let Some(out) = &a.out {
        let mut img = Grid::new(map.biomes.w, map.biomes.h, [0u8; 3]);
        for (d, b) in img.data.iter_mut().zip(&map.biomes.data) {
            *d = b.color();
        }
        save_rgb(out, &img)?;
    }
    if let Some(path) = &a.legend {
        write_text(
            path,
            &serde_json::to_string_pretty(&serde_json::json!({ "seed": a.seed, "biomes": leg }))?,
        )?;
    }
    if let Some(path) = &a.ascii {
        let mut s = String::with_capacity((map.biomes.w + 1) * map.biomes.h);
        for y in 0..map.biomes.h {
            for x in 0..map.biomes.w {
                s.push(map.biomes.get(x, y).glyph());
            }
            s.push('\n');
        }
        write_text(path, &s)?;
    }
    let significant = leg
        .iter()
        .filter(|e| e.fraction >= 0.01 && e.biome != Biome::Ocean)
        .count();
    let mut problems = Vec::new();
    if let Some(n) = a.min_biomes {
        if significant < n {
            problems.push(format!(
                "only {significant} land biomes cover >= 1% (need {n})"
            ));
        }
    }
    if let Some(mx) = a.max_fraction {
        for e in leg.iter().filter(|e| e.fraction > mx) {
            problems.push(format!(
                "{:?} covers {:.1}% (> {:.1}%)",
                e.biome,
                e.fraction * 100.0,
                mx * 100.0
            ));
        }
    }
    let ok = problems.is_empty();
    if a.json {
        gdt_world::cli::print_json(&serde_json::json!({ "ok": ok, "problems": problems,
            "significant_land_biomes": significant, "legend": leg }))?;
    } else {
        for e in leg.iter().filter(|e| e.fraction > 0.0) {
            let bar = "#".repeat((e.fraction * 50.0).round() as usize);
            println!(
                "{} {:<24} {} {:>6.2}% {bar}",
                e.glyph,
                format!("{:?}", e.biome),
                e.color,
                e.fraction * 100.0
            );
        }
        println!("{significant} significant land biomes");
        for pr in &problems {
            println!("FAIL: {pr}");
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
