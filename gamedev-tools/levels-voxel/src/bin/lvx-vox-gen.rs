use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;
use gdt_levels_voxel::common::{to_json, write_text};
use gdt_levels_voxel::vox_gen::{self, GenParams};

/// Seeded voxel terrain generator: 3D-noise density terrain, layered soil, water,
/// spaghetti caves, ore veins, cave glowstone and border-consistent trees. Writes one LVXC
/// chunk file per chunk (`chunk_<x>_<z>.lvxc`) plus `stats.json`. Same seed, same bytes.
#[derive(Parser, Debug)]
#[command(name = "lvx-vox-gen", version)]
struct Args {
    /// Output directory.
    #[arg(short, long)]
    out: PathBuf,
    /// Chunk grid as WxD, e.g. 2x2.
    #[arg(long, default_value = "2x2")]
    chunks: String,
    /// Chunk width/depth in voxels.
    #[arg(long, default_value_t = 32)]
    size: usize,
    /// Chunk height in voxels.
    #[arg(long, default_value_t = 64)]
    height: usize,
    #[arg(long)]
    sea_level: Option<usize>,
    /// Probability of a tree per 7x7 world cell.
    #[arg(long, default_value_t = 0.55)]
    trees: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Print the stats JSON to stdout.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let (nx, nz) = a
        .chunks
        .split_once('x')
        .and_then(|(x, z)| Some((x.parse::<usize>().ok()?, z.parse::<usize>().ok()?)))
        .ok_or_else(|| anyhow::anyhow!("--chunks must look like 2x2"))?;
    anyhow::ensure!(
        nx > 0 && nz > 0 && nx * nz <= 4096,
        "chunk grid must be 1..4096 chunks"
    );
    anyhow::ensure!(
        (4..=1024).contains(&a.size) && (8..=1024).contains(&a.height),
        "size 4..1024, height 8..1024"
    );
    anyhow::ensure!((0.0..=1.0).contains(&a.trees), "--trees must be in 0..1");
    let p = GenParams {
        seed: a.seed,
        size: a.size,
        height: a.height,
        sea_level: a.sea_level.unwrap_or(a.height * 3 / 8).min(a.height - 1),
        tree_chance: a.trees,
        ..Default::default()
    };
    let t = Instant::now();
    let chunks = vox_gen::generate_grid(&p, nx, nz);
    let gen_ms = t.elapsed().as_secs_f64() * 1e3;
    let mut files = Vec::new();
    for ((x, z), c) in &chunks {
        let name = format!("chunk_{x}_{z}.lvxc");
        c.save(&a.out.join(&name))?;
        files.push(name);
    }
    let stats = vox_gen::stats(&chunks);
    let doc = serde_json::json!({
        "seed": a.seed, "chunks": [nx, nz], "chunk_size": [a.size, a.height, a.size], "sea_level": p.sea_level,
        "voxels": chunks.len() * a.size * a.size * a.height, "files": files, "blocks": stats,
    });
    write_text(&a.out.join("stats.json"), &to_json(&doc))?;
    if a.json {
        print!("{}", to_json(&doc));
    } else {
        println!(
            "generated {} chunks of {}x{}x{} in {:.1} ms -> {}",
            chunks.len(),
            a.size,
            a.height,
            a.size,
            gen_ms,
            a.out.display()
        );
        for s in stats.iter().filter(|s| s.count > 0) {
            println!("  {:<10} {:>9} {:>6.2}%", s.block, s.count, s.percent);
        }
    }
    Ok(true)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-vox-gen: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
