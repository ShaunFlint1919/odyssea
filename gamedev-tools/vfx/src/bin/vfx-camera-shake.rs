//! vfx-camera-shake: bake trauma-based camera shake curves and enforce
//! motion-comfort limits (angular velocity/acceleration, peak angle).

use anyhow::Result;
use clap::Parser;
use gdt_vfx::error::write_file;
use gdt_vfx::shake::{bake, check, metrics, ShakeDef};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-camera-shake",
    version,
    about = "Trauma-based camera shake baker with comfort metrics"
)]
struct Cli {
    /// Shake preset (TOML).
    preset: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u32,
    /// Baked curves CSV (time, trauma, yaw, pitch, roll, ox, oy, oz).
    #[arg(long)]
    csv: Option<PathBuf>,
    /// Override the preset's comfort max angular velocity (deg/s).
    #[arg(long)]
    max_angular_velocity: Option<f32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-camera-shake: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let mut def = ShakeDef::load(&cli.preset)?;
    if let Some(v) = cli.max_angular_velocity {
        def.comfort.max_angular_velocity = Some(v);
    }
    let samples = bake(&def, cli.seed);
    let max_angle = def.max_angles_deg.iter().map(|a| a * a).sum::<f32>().sqrt();
    let m = metrics(&samples, def.fps, max_angle);
    let v = check(&m, &def.comfort);
    if let Some(p) = &cli.csv {
        let mut s = String::with_capacity(samples.len() * 72 + 64);
        s.push_str("frame,time,trauma,yaw,pitch,roll,ox,oy,oz\n");
        for (k, r) in samples.iter().enumerate() {
            let _ = write!(s, "{k}");
            for x in r {
                let _ = write!(s, ",{x:.5}");
            }
            s.push('\n');
        }
        write_file(p, s.as_bytes())?;
    }
    let pass = v.is_empty();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "preset": def.name, "seed": cli.seed, "metrics": m, "violations": v, "pass": pass })
            )?
        );
    } else {
        println!(
            "shake '{}' ({} samples @ {} fps, seed {})",
            def.name, m.samples, def.fps, cli.seed
        );
        println!(
            "  peak angle {:.2} deg | rms {:.2} deg | peak offset {:.3}",
            m.peak_angle, m.rms_angle, m.peak_offset
        );
        println!(
            "  peak angular velocity {:.1} deg/s | accel {:.0} deg/s^2 | shaking {:.2}s",
            m.peak_angular_velocity, m.peak_angular_accel, m.shake_seconds
        );
        for x in &v {
            println!("  FAIL {} {:.2} > {:.2}", x.metric, x.value, x.limit);
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
