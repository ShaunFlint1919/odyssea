//! Validate mesh UVs: overlaps, range, degenerate / flipped, texel density.

use clap::Parser;
use gdt_graphics::common::{finish, load_obj};
use gdt_graphics::uv_check::{check, UvOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Check OBJ UVs (e.g. lightmap UVs) for overlaps, out-of-range coords and texel-density variance",
    long_about = "Rasterises UV triangles at texel centres at --resolution to count overlapping texels, \
counts UVs outside [0,1], zero-area and flipped UV triangles, and computes the area-weighted texel \
density (texels per world unit) and its coefficient of variation.\n\n\
Exit codes: 0 ok, 1 problems found, 2 usage/IO error."
)]
struct Cli {
    input: PathBuf,
    /// Lightmap / texture resolution used for rasterisation and density.
    #[arg(long, default_value_t = 256)]
    resolution: u32,
    /// Allowed overlapping texels.
    #[arg(long, default_value_t = 0)]
    max_overlap: usize,
    /// Allowed coefficient of variation of texel density.
    #[arg(long, default_value_t = 0.35)]
    max_density_cv: f64,
    /// Allow UVs outside [0,1] (tiling textures rather than lightmaps).
    #[arg(long)]
    allow_tiling: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mesh = load_obj(&cli.input)?;
    let opt = UvOptions {
        resolution: cli.resolution,
        range_tolerance: 1e-5,
        max_overlap_texels: cli.max_overlap,
        max_density_cv: cli.max_density_cv,
        require_unit_range: !cli.allow_tiling,
    };
    let r = check(&mesh, &opt);
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "{}: {} triangles @ {res}x{res}: {} overlap texels, {:.1}% utilisation, {} out of range, {} flipped, {} degenerate, {} missing",
            cli.input.display(),
            r.triangles,
            r.overlap_texels,
            r.utilisation * 100.0,
            r.out_of_range,
            r.flipped,
            r.degenerate,
            r.missing_uv,
            res = cli.resolution
        );
        println!(
            "  texel density: mean {:.2} texels/unit (min {:.2}, max {:.2}, cv {:.3})",
            r.density.mean_texels_per_unit, r.density.min, r.density.max, r.density.cv
        );
        for (a, b) in r.overlapping_pairs.iter().take(8) {
            println!("  overlap: triangle {a} and triangle {b}");
        }
        for p in &r.problems {
            println!("  FAIL: {p}");
        }
        if r.ok {
            println!("  PASS");
        }
    }
    Ok(r.ok)
}
