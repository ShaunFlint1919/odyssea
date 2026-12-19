use anyhow::Result;
use clap::Parser;
use gdt_physics::broadphase::*;
use gdt_physics::common::{exit_with, load_config, PhysError};
use std::path::PathBuf;
use std::time::Instant;

/// Benchmarks brute force vs sweep-and-prune vs uniform grid on generated or
/// scene AABB sets and verifies that all three report identical pair sets.
/// Exit 1 on mismatch, invalid boxes, or an --expect-pairs mismatch.
#[derive(Parser)]
#[command(name = "phys-broadphase", version)]
struct Cli {
    /// Scene file (JSON/TOML) with `aabbs: [{min:[x,y,z], max:[x,y,z]}]`
    #[arg(long, conflicts_with = "generate")]
    scene: Option<PathBuf>,
    /// Generate this many random boxes instead of loading a scene
    #[arg(long)]
    generate: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// World cube side for generated boxes
    #[arg(long, default_value_t = 100.0)]
    world: f64,
    #[arg(long, default_value_t = 0.5)]
    min_size: f64,
    #[arg(long, default_value_t = 4.0)]
    max_size: f64,
    /// Grid cell size (default: 2x mean extent)
    #[arg(long)]
    cell: Option<f64>,
    /// Timing repetitions per algorithm
    #[arg(long, default_value_t = 5)]
    reps: usize,
    /// Skip brute force when there are more boxes than this
    #[arg(long, default_value_t = 20000)]
    brute_limit: usize,
    /// Fail unless exactly this many pairs are found
    #[arg(long)]
    expect_pairs: Option<usize>,
    #[arg(long)]
    json: bool,
}

fn time<F: FnMut()>(reps: usize, mut f: F) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..reps.max(1) {
        let t = Instant::now();
        f();
        best = best.min(t.elapsed().as_secs_f64() * 1e3);
    }
    best
}

fn run(cli: Cli) -> Result<bool> {
    let boxes = match (&cli.scene, cli.generate) {
        (Some(path), _) => {
            let scene: Scene = load_config(path)?;
            match scene_to_aabbs(&scene) {
                Ok(b) => b,
                Err(e @ PhysError::Invalid(_)) => {
                    eprintln!("validation failed: {e}");
                    return Ok(false);
                }
                Err(e) => return Err(e.into()),
            }
        }
        (None, Some(n)) => generate(n, cli.world, cli.min_size, cli.max_size, cli.seed),
        (None, None) => anyhow::bail!("give --scene <file> or --generate <n>"),
    };
    let cell = cli.cell.unwrap_or_else(|| auto_cell(&boxes));
    anyhow::ensure!(cell > 0.0, "cell size must be positive");

    let (mut sap, mut grid, mut brute, mut scratch) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let t_sap = time(cli.reps, || sweep_and_prune(&boxes, &mut scratch, &mut sap));
    let t_grid = time(cli.reps, || uniform_grid(&boxes, cell, &mut grid));
    let run_brute = boxes.len() <= cli.brute_limit;
    let t_brute = if run_brute {
        Some(time(cli.reps, || brute_force(&boxes, &mut brute)))
    } else {
        None
    };

    let mut ok = sap == grid && (!run_brute || brute == sap);
    let agree = ok;
    if let Some(n) = cli.expect_pairs {
        ok &= sap.len() == n;
    }
    if cli.json {
        let r = serde_json::json!({
            "boxes": boxes.len(), "cell": cell, "pairs": sap.len(),
            "ms": {"sap": t_sap, "grid": t_grid, "brute": t_brute},
            "agree": agree, "expect_pairs": cli.expect_pairs, "ok": ok,
            "sample_pairs": sap.iter().take(20).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!("boxes: {}  grid cell: {cell:.3}", boxes.len());
        println!("{:<16} {:>10} {:>10}", "algorithm", "pairs", "best ms");
        println!(
            "{:<16} {:>10} {:>10.3}",
            "sweep-and-prune",
            sap.len(),
            t_sap
        );
        println!("{:<16} {:>10} {:>10.3}", "uniform-grid", grid.len(), t_grid);
        match t_brute {
            Some(t) => println!("{:<16} {:>10} {:>10.3}", "brute-force", brute.len(), t),
            None => println!("{:<16} {:>10} {:>10}", "brute-force", "-", "skipped"),
        }
        println!("pair sets {}", if agree { "identical" } else { "DIFFER" });
        if let Some(n) = cli.expect_pairs {
            println!("expected {n} pairs, found {}", sap.len());
        }
        println!("{}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
