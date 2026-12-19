use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;
use gdt_levels_voxel::common::{to_json, Chunk, Rng};
use gdt_levels_voxel::vox_raycast as rc;

/// Voxel DDA raycasting (Amanatides–Woo) for picking and line of sight: verifies against
/// an exact brute force, benchmarks rays/second and runs a seeded block-edit simulation.
/// Exit codes: 0 ok, 1 DDA/brute-force mismatch, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-vox-raycast", version)]
struct Args {
    /// LVXC chunk file.
    chunk: PathBuf,
    /// Rays for the throughput benchmark.
    #[arg(long, default_value_t = 100_000)]
    rays: usize,
    /// Rays to verify against brute force.
    #[arg(long, default_value_t = 500)]
    verify: usize,
    /// Random point pairs for the line-of-sight statistic.
    #[arg(long, default_value_t = 2000)]
    los_pairs: usize,
    /// Block edits (alternating break/place) in the simulation.
    #[arg(long, default_value_t = 500)]
    edits: usize,
    /// Maximum ray length in voxels.
    #[arg(long, default_value_t = 96.0)]
    reach: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Use the reference (unoptimized) traversal.
    #[arg(long)]
    reference: bool,
    /// Save the edited chunk here.
    #[arg(long)]
    out_chunk: Option<PathBuf>,
    /// Include wall-clock timings (non-deterministic).
    #[arg(long)]
    timing: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let mut c = Chunk::load(&a.chunk)?;
    let cast = if a.reference {
        rc::raycast_reference
    } else {
        rc::raycast
    };
    let mut r = Rng::new(a.seed);
    let mut mismatches = 0;
    for _ in 0..a.verify {
        let o = rc::random_origin(&mut r, &c, 8.0);
        let d = rc::random_dir(&mut r);
        if !rc::same_hit(
            cast(&c, o, d, a.reach),
            rc::raycast_brute(&c, o, d, a.reach),
        ) {
            mismatches += 1;
        }
    }
    let mut r = Rng::new(a.seed ^ 0xBEEF);
    let rays: Vec<([f64; 3], [f64; 3])> = (0..a.rays)
        .map(|_| (rc::random_origin(&mut r, &c, 8.0), rc::random_dir(&mut r)))
        .collect();
    let t = Instant::now();
    let (mut hits, mut tsum) = (0usize, 0.0f64);
    for (o, d) in &rays {
        if let Some(h) = cast(&c, *o, *d, a.reach) {
            hits += 1;
            tsum += h.t;
        }
    }
    let secs = t.elapsed().as_secs_f64();
    let mut visible = 0;
    for _ in 0..a.los_pairs {
        let p = rc::random_origin(&mut r, &c, 0.0);
        let q = rc::random_origin(&mut r, &c, 0.0);
        visible += rc::line_of_sight(&c, p, q) as usize;
    }
    let sim = rc::simulate_edits(&mut c, &mut r, a.edits, a.reach);
    if let Some(p) = &a.out_chunk {
        c.save(p)?;
    }
    let ok = mismatches == 0;
    let mrays = a.rays as f64 / secs.max(1e-12) / 1e6;
    if a.json {
        print!(
            "{}",
            to_json(
                &serde_json::json!({"ok": ok, "verified": a.verify, "mismatches": mismatches, "rays": a.rays, "hits": hits,
                "mean_hit_t": if hits > 0 { (tsum / hits as f64 * 1e6).round() / 1e6 } else { 0.0 },
                "los_pairs": a.los_pairs, "los_visible": visible, "edit_sim": sim,
                "mrays_per_s": if a.timing { Some(mrays) } else { None }})
            )
        );
    } else {
        println!(
            "verified {} rays vs brute force: {} mismatches",
            a.verify, mismatches
        );
        println!(
            "{} rays, {} hits; line of sight {}/{} pairs visible",
            a.rays, hits, visible, a.los_pairs
        );
        println!(
            "edit sim: {} picks, {} broken, {} placed, {} blocked, {} misses, checksum {:016x}",
            sim.picks, sim.broken, sim.placed, sim.blocked_places, sim.misses, sim.checksum
        );
        if a.timing {
            println!(
                "throughput: {mrays:.2} Mrays/s ({})",
                if a.reference { "reference" } else { "fast" }
            );
        }
        println!("{}", if ok { "OK" } else { "FAILED" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-vox-raycast: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
