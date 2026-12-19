//! vfx-lens: depth-of-field / circle-of-confusion calculator and
//! field-of-view converter for cinematic cameras.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_vfx::lens::{coc_at, dof, focal_for_hfov, fov, h_to_v, parse_aspect, v_to_h, Sensor};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-lens",
    version,
    about = "Depth-of-field and field-of-view calculator"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Near/far focus, hyperfocal distance and a CoC-per-depth table.
    Dof {
        /// Focal length (mm).
        #[arg(long)]
        focal: f64,
        /// Aperture f-number.
        #[arg(long)]
        fstop: f64,
        /// Focus distance (m).
        #[arg(long)]
        focus: f64,
        /// Sensor preset (full-frame, aps-c, super35, mft, 1inch, imax) or WxH mm.
        #[arg(long, default_value = "full-frame")]
        sensor: String,
        /// Circle of confusion (mm); default diagonal/1500.
        #[arg(long)]
        coc: Option<f64>,
        /// Horizontal render resolution for CoC in pixels.
        #[arg(long, default_value_t = 1920)]
        width_px: u32,
        /// Depths (m) for the CoC table.
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "0.5,1,2,3,5,10,20,50,100"
        )]
        depths: Vec<f64>,
        /// Fail unless everything from this distance (m) is in focus...
        #[arg(long)]
        require_near: Option<f64>,
        /// ...up to this distance (m).
        #[arg(long)]
        require_far: Option<f64>,
    },
    /// Field of view of a focal length on a sensor.
    Fov {
        #[arg(long)]
        focal: f64,
        #[arg(long, default_value = "full-frame")]
        sensor: String,
        /// Output aspect (e.g. 16:9, 2.39); crops the sensor.
        #[arg(long)]
        aspect: Option<String>,
    },
    /// Convert FOVs between axes/aspects (Hor+), and to focal length.
    Convert {
        /// Horizontal FOV (deg) at --from-aspect.
        #[arg(long, conflicts_with = "vfov")]
        hfov: Option<f64>,
        /// Vertical FOV (deg).
        #[arg(long)]
        vfov: Option<f64>,
        #[arg(long, default_value = "16:9")]
        from_aspect: String,
        /// Target aspect, keeping vertical FOV (Hor+).
        #[arg(long)]
        to_aspect: Option<String>,
        #[arg(long, default_value = "full-frame")]
        sensor: String,
    },
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-lens: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn m(mm: f64) -> f64 {
    mm / 1000.0
}

fn run_cli(cli: Cli) -> Result<u8> {
    match cli.cmd {
        Cmd::Dof {
            focal,
            fstop,
            focus,
            sensor,
            coc,
            width_px,
            depths,
            require_near,
            require_far,
        } => {
            let sensor = Sensor::parse(&sensor)?;
            let c = coc.unwrap_or_else(|| sensor.default_coc());
            let s = focus * 1000.0;
            let d = dof(focal, fstop, s, c)?;
            let px_per_mm = width_px as f64 / sensor.w;
            let table: Vec<(f64, f64, f64)> = depths
                .iter()
                .filter(|&&x| x > 0.0)
                .map(|&x| {
                    let mm = coc_at(focal, fstop, s, x * 1000.0);
                    (x, mm, mm * px_per_mm)
                })
                .collect();
            let mut fails = Vec::new();
            if let Some(n) = require_near.filter(|&n| m(d.near) > n + 1e-9) {
                fails.push(format!(
                    "near focus {:.3} m is beyond required {n} m",
                    m(d.near)
                ));
            }
            if let Some(f) = require_far.filter(|&f| m(d.far) < f - 1e-9) {
                fails.push(format!(
                    "far focus {:.3} m is short of required {f} m",
                    m(d.far)
                ));
            }
            let pass = fails.is_empty();
            if cli.json {
                let rows: Vec<_> = table
                    .iter()
                    .map(|r| serde_json::json!({ "depth_m": r.0, "coc_mm": r.1, "coc_px": r.2 }))
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "coc_mm": c, "hyperfocal_m": m(d.hyperfocal), "near_m": m(d.near),
                        "far_m": if d.far.is_finite() { serde_json::json!(m(d.far)) } else { serde_json::json!("inf") },
                        "coc_table": rows, "failures": fails, "pass": pass,
                    }))?
                );
            } else {
                let far = if d.far.is_finite() {
                    format!("{:.3} m", m(d.far))
                } else {
                    "infinity".into()
                };
                println!(
                    "{focal} mm f/{fstop} focused at {focus} m (CoC {c:.4} mm, {}x{} mm sensor)",
                    sensor.w, sensor.h
                );
                println!(
                    "  hyperfocal {:.3} m | near {:.3} m | far {far}",
                    m(d.hyperfocal),
                    m(d.near)
                );
                println!("  depth(m)   CoC(mm)   CoC(px @ {width_px})");
                for (x, mm, px) in &table {
                    println!(
                        "  {x:>8.2}  {mm:>8.4}  {px:>8.2}{}",
                        if *mm <= c { "  sharp" } else { "" }
                    );
                }
                for f in &fails {
                    println!("FAIL {f}");
                }
                println!("{}", if pass { "PASS" } else { "FAIL" });
            }
            Ok(if pass {
                gdt_vfx::EXIT_OK
            } else {
                gdt_vfx::EXIT_CHECK_FAILED
            })
        }
        Cmd::Fov {
            focal,
            sensor,
            aspect,
        } => {
            anyhow::ensure!(focal > 0.0, "--focal must be > 0");
            let s = Sensor::parse(&sensor)?;
            let a = aspect.as_deref().map(parse_aspect).transpose()?;
            let f = fov(s, focal, a);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&f)?);
            } else {
                println!(
                    "{focal} mm on {:.2}x{:.2} mm: hfov {:.2} deg, vfov {:.2} deg, dfov {:.2} deg",
                    f.sensor_used.w, f.sensor_used.h, f.horizontal, f.vertical, f.diagonal
                );
            }
            Ok(gdt_vfx::EXIT_OK)
        }
        Cmd::Convert {
            hfov,
            vfov,
            from_aspect,
            to_aspect,
            sensor,
        } => {
            let a = parse_aspect(&from_aspect)?;
            let v = match (hfov, vfov) {
                (Some(h), None) => h_to_v(h, a),
                (None, Some(v)) => v,
                _ => anyhow::bail!("give exactly one of --hfov / --vfov"),
            };
            anyhow::ensure!(v > 0.0 && v < 180.0, "FOV must be in (0, 180)");
            let h = v_to_h(v, a);
            let target = to_aspect.as_deref().map(parse_aspect).transpose()?;
            let h2 = target.map(|t| v_to_h(v, t));
            let s = Sensor::parse(&sensor)?.crop(a);
            let focal = focal_for_hfov(s.w, h);
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "hfov": h, "vfov": v, "aspect": a, "focal_mm": focal,
                        "target_aspect": target, "target_hfov": h2,
                    }))?
                );
            } else {
                println!("aspect {a:.4}: hfov {h:.3} deg, vfov {v:.3} deg, focal {focal:.2} mm on {:.2} mm wide gate", s.w);
                if let (Some(t), Some(h2)) = (target, h2) {
                    println!("Hor+ at aspect {t:.4}: hfov {h2:.3} deg (vfov kept {v:.3} deg)");
                }
            }
            Ok(gdt_vfx::EXIT_OK)
        }
    }
}
