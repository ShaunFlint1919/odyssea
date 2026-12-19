use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;
use gdt_levels_voxel::common::{save_png, to_json, Chunk, Rng};
use gdt_levels_voxel::vox_light::{self, FastLighting, LightEngine, Lighting};

/// Voxel flood-fill lighting (sky columns + block light BFS) with incremental updates on
/// block edits. Applies seeded random edits, checks the incremental field against a full
/// recompute and reports timing for both.
/// Exit codes: 0 ok, 1 incremental/recompute mismatch, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-vox-light", version)]
struct Args {
    /// LVXC chunk file.
    chunk: PathBuf,
    /// Number of random block edits to apply incrementally.
    #[arg(long, default_value_t = 200)]
    edits: usize,
    /// Compare against a full recompute every K edits (0 = only at the end).
    #[arg(long, default_value_t = 1)]
    verify_every: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write a light slice PNG at --slice-y (after the edits).
    #[arg(long)]
    png: Option<PathBuf>,
    #[arg(long)]
    slice_y: Option<usize>,
    /// Use the reference (unoptimized) engine.
    #[arg(long)]
    reference: bool,
    /// Include wall-clock timings (non-deterministic) in the output.
    #[arg(long)]
    timing: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    if a.reference {
        run_with::<Lighting>(&a)
    } else {
        run_with::<FastLighting>(&a)
    }
}

fn run_with<E: LightEngine>(a: &Args) -> anyhow::Result<bool> {
    let mut c = Chunk::load(&a.chunk)?;
    let t0 = Instant::now();
    let mut light = E::compute(&c);
    let mut full_ms = t0.elapsed().as_secs_f64() * 1e3;
    if a.timing {
        full_ms = gdt_levels_voxel::common::bench_best(5, 0.1, || {
            drop(std::hint::black_box(E::compute(&c)))
        }) * 1e3;
    }
    let before = light.export().summary(&c);
    let mut r = Rng::new(a.seed);
    let (mut inc_s, mut mismatches, mut checks) = (0.0, 0usize, 0usize);
    for k in 0..a.edits {
        let (x, y, z, b) = vox_light::random_edit(&mut r, &c);
        let t = Instant::now();
        light.edit(&mut c, x, y, z, b);
        inc_s += t.elapsed().as_secs_f64();
        let last = k + 1 == a.edits;
        if (a.verify_every > 0 && (k + 1) % a.verify_every == 0) || last {
            checks += 1;
            if !light.same(&E::compute(&c)) {
                mismatches += 1;
            }
        }
    }
    let after = light.export().summary(&c);
    if let Some(p) = &a.png {
        let y = a.slice_y.unwrap_or(c.sy / 3).min(c.sy - 1);
        let (w, h, rgb) = light.export().slice_rgb(&c, y, 4);
        save_png(p, w, h, rgb)?;
    }
    let ok = mismatches == 0;
    let per_edit_us = if a.edits > 0 {
        inc_s * 1e6 / a.edits as f64
    } else {
        0.0
    };
    let timing = a.timing.then(|| {
        serde_json::json!({"full_recompute_ms": full_ms, "incremental_us_per_edit": per_edit_us,
        "speedup": full_ms * 1e3 / per_edit_us.max(1e-9)})
    });
    if a.json {
        print!(
            "{}",
            to_json(
                &serde_json::json!({"ok": ok, "chunk": [c.sx, c.sy, c.sz], "edits": a.edits, "checks": checks,
                "mismatches": mismatches, "before": before, "after": after, "timing": timing})
            )
        );
    } else {
        println!(
            "{}x{}x{}: {} open voxels, {} lit, {} sky, mean level {:.2}",
            c.sx,
            c.sy,
            c.sz,
            before.open_voxels,
            before.lit_voxels,
            before.sky_voxels,
            before.mean_level
        );
        println!(
            "{} edits, {} checks vs full recompute, {} mismatches; after: {} lit, mean {:.2}",
            a.edits, checks, mismatches, after.lit_voxels, after.mean_level
        );
        if a.timing {
            println!(
                "full recompute {full_ms:.3} ms, incremental {per_edit_us:.2} us/edit ({:.0}x faster)",
                full_ms * 1e3 / per_edit_us.max(1e-9)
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
            eprintln!("lvx-vox-light: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
