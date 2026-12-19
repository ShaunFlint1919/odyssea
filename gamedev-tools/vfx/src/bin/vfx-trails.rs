//! vfx-trails: ribbon/trail mesh generator from a path CSV -> OBJ + stats,
//! failing on folded (self-intersecting) ribbons or triangle budgets.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_vfx::curve::{Curve, Interp};
use gdt_vfx::error::{read_to_string, write_file};
use gdt_vfx::math::Vec3;
use gdt_vfx::trail::{build, parse_csv, to_obj, TrailParams, UvMode};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-trails",
    version,
    about = "Generate a trail/ribbon mesh (OBJ) from a path CSV of x,y,z[,width]"
)]
struct Cli {
    /// Path CSV.
    path: PathBuf,
    /// Output OBJ.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Base ribbon width (world units).
    #[arg(long, default_value_t = 0.25)]
    width: f32,
    /// Width-over-length keys "t:v,t:v,..." (smooth interpolation).
    #[arg(long)]
    width_curve: Option<String>,
    /// Catmull-Rom subdivisions per input segment.
    #[arg(long, default_value_t = 4)]
    subdiv: u32,
    /// Minimum distance between kept points.
    #[arg(long, default_value_t = 0.02)]
    min_seg: f32,
    /// UV tile length in world units; 0 = stretch over the trail.
    #[arg(long, default_value_t = 1.0)]
    tile: f32,
    /// Reference normal for the ribbon plane "x,y,z".
    #[arg(long, default_value = "0,0,1")]
    up: String,
    /// Fail above this many triangles.
    #[arg(long)]
    max_tris: Option<usize>,
    /// Do not fail on folds.
    #[arg(long)]
    allow_folds: bool,
    #[arg(long)]
    json: bool,
}

fn parse_floats(s: &str, sep: char) -> Result<Vec<f32>> {
    s.split(sep)
        .map(|v| {
            v.trim()
                .parse::<f32>()
                .with_context(|| format!("bad number '{v}'"))
        })
        .collect()
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-trails: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let path = parse_csv(&read_to_string(&cli.path)?)?;
    let width_over_length = match &cli.width_curve {
        None => Curve::constant([1.0]),
        Some(s) => {
            let mut keys = Vec::new();
            for kv in s.split(',') {
                let v = parse_floats(kv, ':')?;
                anyhow::ensure!(v.len() == 2, "width-curve key '{kv}' must be t:v");
                keys.push((v[0], [v[1]]));
            }
            Curve::new(keys, Interp::Smooth)?
        }
    };
    let up = parse_floats(&cli.up, ',')?;
    anyhow::ensure!(up.len() == 3, "--up needs x,y,z");
    let params = TrailParams {
        subdiv: cli.subdiv,
        min_seg: cli.min_seg,
        base_width: cli.width,
        width_over_length,
        uv: if cli.tile > 0.0 {
            UvMode::Tile(cli.tile)
        } else {
            UvMode::Stretch
        },
        up: Vec3::new(up[0], up[1], up[2]),
    };
    let (mesh, stats) = build(&path, &params)?;
    if let Some(out) = &cli.out {
        let name = out
            .file_stem()
            .map_or("trail".into(), |s| s.to_string_lossy().into_owned());
        write_file(out, to_obj(&mesh, &name).as_bytes())?;
    }
    let mut failures = Vec::new();
    if stats.folds > 0 && !cli.allow_folds {
        failures.push(format!(
            "{} folded points: half-width exceeds curvature radius (min radius {:.4})",
            stats.folds, stats.min_radius
        ));
    }
    if let Some(m) = cli.max_tris.filter(|&m| stats.triangles > m) {
        failures.push(format!("{} triangles > budget {m}", stats.triangles));
    }
    let pass = failures.is_empty();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "stats": stats, "failures": failures, "pass": pass })
            )?
        );
    } else {
        println!(
            "trail: {} input -> {} smoothed -> {} kept points, length {:.3}",
            stats.input_points, stats.smoothed_points, stats.kept_points, stats.length
        );
        println!(
            "mesh: {} verts, {} tris, max width {:.3}, min radius {:.4}, folds {}",
            stats.vertices, stats.triangles, stats.max_width, stats.min_radius, stats.folds
        );
        for f in &failures {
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
