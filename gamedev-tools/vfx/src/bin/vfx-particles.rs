//! vfx-particles: deterministic CPU particle simulation of a TOML effect,
//! reporting per-frame stats and optionally rendering additive PNG frames.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_vfx::budget::Violation;
use gdt_vfx::effect::EffectDef;
use gdt_vfx::img::{save_rgba, Canvas};
use gdt_vfx::particles::run;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "vfx-particles",
    version,
    about = "Simulate a particle effect: per-frame stats, PNG renders, budget limits"
)]
struct Cli {
    /// Effect definition (TOML).
    effect: PathBuf,
    /// RNG seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Fixed simulation rate (frames per second).
    #[arg(long, default_value_t = 60.0)]
    fps: f32,
    /// Override the effect's duration (seconds).
    #[arg(long)]
    duration: Option<f32>,
    /// Directory for PNG frame renders.
    #[arg(long)]
    frames_dir: Option<PathBuf>,
    /// Render every Nth frame.
    #[arg(long, default_value_t = 1)]
    render_every: u32,
    /// Write per-frame stats CSV.
    #[arg(long)]
    stats_csv: Option<PathBuf>,
    /// Fail if peak alive particles exceed this.
    #[arg(long)]
    max_alive: Option<u32>,
    /// Fail if peak overdraw exceeds this.
    #[arg(long)]
    max_overdraw: Option<f32>,
    /// Fail if more spawns than this were dropped by pool capacity.
    #[arg(long)]
    max_dropped: Option<u64>,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-particles: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    anyhow::ensure!(
        cli.fps > 0.0 && cli.render_every > 0,
        "--fps and --render-every must be > 0"
    );
    let def = EffectDef::load(&cli.effect)?;
    let duration = cli.duration.unwrap_or(def.duration);
    let [w, h] = def.view.resolution;
    let mut canvas = cli.frames_dir.as_ref().map(|_| Canvas::new(w, h));
    let mut rendered = 0u32;
    let t0 = Instant::now();
    let (summary, stats) = run(&def, cli.seed, cli.fps, duration, |sim, st| {
        if let (Some(dir), Some(c)) = (&cli.frames_dir, canvas.as_mut()) {
            if st.frame % cli.render_every == 0 {
                sim.render(c);
                save_rgba(
                    &dir.join(format!("frame_{:05}.png", st.frame)),
                    w,
                    h,
                    c.to_rgba8(),
                )?;
                rendered += 1;
            }
        }
        Ok(())
    })?;
    let secs = t0.elapsed().as_secs_f64();
    let particle_steps: f64 = stats.iter().map(|s| s.alive as f64).sum();
    eprintln!(
        "vfx-particles: {} frames in {:.3}s ({:.1} M particle-steps/s, {} PNGs)",
        summary.frames,
        secs,
        particle_steps / secs.max(1e-9) / 1e6,
        rendered
    );
    if let Some(p) = &cli.stats_csv {
        let mut s = String::with_capacity(stats.len() * 40 + 64);
        s.push_str("frame,time,alive,spawned,dropped,overdraw\n");
        for f in &stats {
            let _ = writeln!(
                s,
                "{},{:.5},{},{},{},{:.5}",
                f.frame, f.time, f.alive, f.spawned, f.dropped, f.overdraw
            );
        }
        gdt_vfx::error::write_file(p, s.as_bytes()).context("writing stats CSV")?;
    }
    let mut violations = Vec::new();
    let mut lim = |m: &str, v: f64, l: Option<f64>| {
        if let Some(l) = l.filter(|&l| v > l) {
            violations.push(Violation {
                metric: m.into(),
                value: v,
                limit: l,
            });
        }
    };
    lim(
        "peak_alive",
        summary.peak_alive as f64,
        cli.max_alive.map(f64::from),
    );
    lim(
        "peak_overdraw",
        summary.peak_overdraw as f64,
        cli.max_overdraw.map(f64::from),
    );
    lim(
        "dropped",
        summary.total_dropped as f64,
        cli.max_dropped.map(|d| d as f64),
    );
    let pass = violations.is_empty();
    if cli.json {
        let j = serde_json::json!({ "summary": summary, "violations": violations, "pass": pass });
        println!("{}", serde_json::to_string_pretty(&j)?);
    } else {
        println!(
            "effect {} (seed {}, {} frames @ {} fps)",
            summary.effect, summary.seed, summary.frames, summary.fps
        );
        println!(
            "  peak alive {} @ frame {} | mean {:.1} | spawned {} | dropped {}",
            summary.peak_alive,
            summary.peak_frame,
            summary.mean_alive,
            summary.total_spawned,
            summary.total_dropped
        );
        println!(
            "  overdraw peak {:.2}x mean {:.2}x",
            summary.peak_overdraw, summary.mean_overdraw
        );
        for e in &summary.emitters {
            println!(
                "  - {:<16} peak {:>6}/{:<6} dropped {}",
                e.name, e.peak_alive, e.capacity, e.dropped
            );
        }
        for v in &violations {
            println!("  FAIL {}: {:.3} > {:.3}", v.metric, v.value, v.limit);
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
