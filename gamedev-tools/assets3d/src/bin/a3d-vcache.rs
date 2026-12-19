//! Vertex-cache and overdraw analyser / reorderer for glTF index buffers.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json, write_bytes, Rng};
use gdt_assets3d::gltf::{get_usize, Gltf};
use gdt_assets3d::vcache::{analyze_fifo, forsyth, overdraw, CacheStats};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Vertex-cache (ACMR/ATVR, FIFO model) and overdraw analysis, with Forsyth reordering",
    long_about = "For every triangle primitive: FIFO cache ACMR/ATVR at --cache-size, the same after \
Forsyth reordering, a seeded random-order baseline, and an overdraw ratio from a software \
rasteriser over 6 axis views. -o writes a GLB with the reordered index buffers.\n\n\
Exit codes: 0 ok, 1 ACMR or overdraw above the limit, 2 usage/IO/parse error."
)]
struct Cli {
    file: PathBuf,
    #[arg(long, default_value_t = 16)]
    cache_size: usize,
    /// Fail when any primitive's current ACMR exceeds this.
    #[arg(long)]
    max_acmr: Option<f64>,
    /// Fail when any primitive's overdraw ratio exceeds this.
    #[arg(long)]
    max_overdraw: Option<f64>,
    /// Rasteriser resolution for the overdraw estimate.
    #[arg(long, default_value_t = 128)]
    overdraw_res: usize,
    /// Seed for the random-order baseline.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write a GLB with Forsyth-reordered indices.
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct PrimReport {
    mesh: usize,
    primitive: usize,
    current: CacheStats,
    optimized: CacheStats,
    random_baseline: CacheStats,
    overdraw: f64,
    pass: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut g = Gltf::load(&cli.file).with_context(|| format!("loading {}", cli.file.display()))?;
    let mut rng = Rng::new(cli.seed);
    let mut reports = Vec::new();
    for (m, p) in g.primitives() {
        let t = g.tri_mesh(m, p)?;
        let n = t.positions.len();
        let current = analyze_fifo(&t.indices, n, cli.cache_size);
        let opt = forsyth(&t.indices, n);
        let optimized = analyze_fifo(&opt, n, cli.cache_size);
        let mut tris: Vec<[u32; 3]> = t
            .indices
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        rng.shuffle(&mut tris);
        let shuffled: Vec<u32> = tris.iter().flatten().copied().collect();
        let random_baseline = analyze_fifo(&shuffled, n, cli.cache_size);
        let od = overdraw(&t.positions, &t.indices, cli.overdraw_res.clamp(8, 2048));
        let pass = cli.max_acmr.is_none_or(|x| current.acmr <= x)
            && cli.max_overdraw.is_none_or(|x| od <= x);
        if cli.output.is_some() {
            let prim = &g.json["meshes"][m]["primitives"][p];
            let mode = get_usize(prim, "mode").unwrap_or(4);
            if let (4, Some(ia)) = (mode, get_usize(prim, "indices")) {
                g.write_u32(ia, &opt)?;
            }
        }
        reports.push(PrimReport {
            mesh: m,
            primitive: p,
            current,
            optimized,
            random_baseline,
            overdraw: od,
            pass,
        });
    }
    if let Some(out) = &cli.output {
        // Index min/max are unchanged by reordering, so the JSON stays valid.
        write_bytes(out, &g.to_glb()?)?;
    }
    let ok = reports.iter().all(|r| r.pass);
    if cli.json {
        print_json(&reports);
    } else {
        println!("{} (FIFO cache {})", cli.file.display(), cli.cache_size);
        for r in &reports {
            println!(
                "  mesh {} prim {}: {} tris  ACMR {:.3} (forsyth {:.3}, random {:.3})  ATVR {:.3} -> {:.3}  overdraw {:.3}{}",
                r.mesh, r.primitive, r.current.triangles, r.current.acmr, r.optimized.acmr, r.random_baseline.acmr,
                r.current.atvr, r.optimized.atvr, r.overdraw, if r.pass { "" } else { "  FAIL" }
            );
        }
        if let Some(o) = &cli.output {
            println!("  wrote reordered GLB {}", o.display());
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
