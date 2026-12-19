use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Parser;
use gdt_world::common::{save_gray16, save_rgb, terrain_color, Grid};
use gdt_world::terrain::{compute_stats, generate, NoiseKind, TerrainParams};

/// Heightmap generator: fBm/ridged noise + hydraulic and thermal erosion.
/// Writes a 16-bit grayscale PNG, an optional colour preview and stats.
#[derive(Parser, Debug)]
#[command(name = "world-terrain", version)]
struct Args {
    #[arg(long, default_value_t = 256)]
    width: usize,
    #[arg(long, default_value_t = 256)]
    height: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Noise feature size in cells.
    #[arg(long, default_value_t = 96.0)]
    scale: f64,
    #[arg(long, default_value_t = 6)]
    octaves: u32,
    #[arg(long, value_enum, default_value_t = NoiseKind::Mixed)]
    noise: NoiseKind,
    /// Number of hydraulic erosion droplets.
    #[arg(long, default_value_t = 20_000)]
    droplets: usize,
    #[arg(long, default_value_t = 10)]
    thermal_iters: usize,
    #[arg(long, default_value_t = 0.008)]
    talus: f64,
    /// Water level in normalised height [0,1].
    #[arg(long, default_value_t = 0.35)]
    sea_level: f64,
    /// World units of height per normalised unit (for slope stats, cell = 1 unit).
    #[arg(long, default_value_t = 64.0)]
    vertical_scale: f64,
    /// 16-bit heightmap PNG output.
    #[arg(long, short)]
    out: PathBuf,
    /// Optional coloured preview PNG.
    #[arg(long)]
    preview: Option<PathBuf>,
    /// Fail (exit 1) if water coverage exceeds this fraction.
    #[arg(long)]
    max_water: Option<f64>,
    /// Fail (exit 1) if water coverage is below this fraction.
    #[arg(long)]
    min_water: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    anyhow::ensure!(a.width >= 4 && a.height >= 4, "map must be at least 4x4");
    anyhow::ensure!(a.scale > 0.0, "--scale must be positive");
    let p = TerrainParams {
        width: a.width,
        height: a.height,
        seed: a.seed,
        scale: a.scale,
        octaves: a.octaves.clamp(1, 12),
        kind: a.noise,
        droplets: a.droplets,
        thermal_iters: a.thermal_iters,
        talus: a.talus,
        sea_level: a.sea_level,
    };
    let (g, moved) = generate(&p);
    save_gray16(&a.out, &g).context("writing heightmap")?;
    if let Some(prev) = &a.preview {
        let mut c = Grid::new(g.w, g.h, [0u8; 3]);
        for (dst, &h) in c.data.iter_mut().zip(&g.data) {
            *dst = terrain_color(h, p.sea_level);
        }
        save_rgb(prev, &c).context("writing preview")?;
    }
    let stats = compute_stats(&g, &p, a.vertical_scale, moved);
    let mut ok = true;
    let mut problems = Vec::new();
    if let Some(m) = a.max_water {
        if stats.water_coverage > m {
            ok = false;
            problems.push(format!(
                "water coverage {:.3} > max {m}",
                stats.water_coverage
            ));
        }
    }
    if let Some(m) = a.min_water {
        if stats.water_coverage < m {
            ok = false;
            problems.push(format!(
                "water coverage {:.3} < min {m}",
                stats.water_coverage
            ));
        }
    }
    if a.json {
        gdt_world::cli::print_json(&serde_json::json!({
            "ok": ok, "problems": problems, "stats": stats,
            "out": a.out.display().to_string(),
        }))?;
    } else {
        println!(
            "terrain {}x{} seed {} -> {}",
            stats.width,
            stats.height,
            stats.seed,
            a.out.display()
        );
        println!(
            "mean {:.3}  water {:.1}%  sediment moved {:.2}",
            stats.mean,
            stats.water_coverage * 100.0,
            stats.sediment_moved
        );
        for b in &stats.slope_histogram {
            let bar = "#".repeat((b.fraction * 60.0).round() as usize);
            println!(
                "  {:>2}-{:<2} deg {:>6.2}% {bar}",
                b.from_deg,
                b.to_deg,
                b.fraction * 100.0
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
