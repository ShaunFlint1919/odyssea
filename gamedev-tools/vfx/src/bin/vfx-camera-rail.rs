//! vfx-camera-rail: cinematic camera rail sampler with arc-length
//! reparameterisation and speed/acceleration/turn-rate checks.

use anyhow::Result;
use clap::Parser;
use gdt_vfx::error::write_file;
use gdt_vfx::rail::{check, sample, RailDef};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-camera-rail",
    version,
    about = "Sample a keyframed camera rail at constant/eased speed and check motion limits"
)]
struct Cli {
    /// Rail definition (TOML).
    rail: PathBuf,
    /// Per-frame samples CSV.
    #[arg(long)]
    csv: Option<PathBuf>,
    /// Override duration (seconds).
    #[arg(long)]
    duration: Option<f32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-camera-rail: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let mut def = RailDef::load(&cli.rail)?;
    if let Some(d) = cli.duration {
        anyhow::ensure!(d > 0.0, "--duration must be > 0");
        def.duration = d;
    }
    let (samples, report) = sample(&def);
    let v = check(&report, &def.limits);
    if let Some(p) = &cli.csv {
        let mut s = String::with_capacity(samples.len() * 128 + 128);
        s.push_str("frame,time,px,py,pz,tx,ty,tz,fov_deg,speed,accel,turn_deg_s\n");
        for r in &samples {
            let _ = writeln!(
                s,
                "{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.2},{:.4},{:.4},{:.3}",
                r.frame,
                r.time,
                r.pos[0],
                r.pos[1],
                r.pos[2],
                r.target[0],
                r.target[1],
                r.target[2],
                def.fov_deg,
                r.speed,
                r.accel,
                r.turn_deg_s
            );
        }
        write_file(p, s.as_bytes())?;
    }
    let pass = v.is_empty();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "rail": def.name, "report": report, "violations": v, "pass": pass })
            )?
        );
    } else {
        println!(
            "rail '{}': {} keys, length {:.3}, {} frames @ {} fps ({:?})",
            def.name,
            def.keys.len(),
            report.length,
            report.frames,
            def.fps,
            def.ease
        );
        println!(
            "  peak speed {:.3}/s | accel {:.3}/s^2 | turn {:.1} deg/s | speed uniformity err {:.2}%",
            report.peak_speed,
            report.peak_accel,
            report.peak_turn_deg_s,
            report.speed_uniformity_error * 100.0
        );
        for x in &v {
            println!("  FAIL {} {:.3} > {:.3}", x.metric, x.value, x.limit);
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
