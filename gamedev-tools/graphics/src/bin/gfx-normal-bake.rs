//! Heightmap -> tangent-space normal map, and normal map validation.

use clap::{Parser, Subcommand};
use gdt_graphics::common::{finish, load_png, save_png};
use gdt_graphics::normal_bake::{bake, check, BakeOptions, Height, Kernel, Wrap};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Bake tangent-space normal maps from heightmaps, or validate existing normal maps",
    long_about = "bake: heightmap PNG (luma or one channel) -> RGB normal map using Sobel, Scharr or \
central differences with strength, clamp/repeat/mirror wrapping and OpenGL (+Y) or DirectX (-Y) green.\n\
check: decodes a normal map and verifies vectors are unit length and face outward.\n\n\
Exit codes: 0 ok, 1 check found invalid normals, 2 usage/IO error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Bake a normal map from a heightmap.
    Bake {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Height scale; larger = bumpier.
        #[arg(long, default_value_t = 2.0)]
        strength: f32,
        #[arg(long, value_enum, default_value = "sobel")]
        kernel: Kernel,
        #[arg(long, value_enum, default_value = "repeat")]
        wrap: Wrap,
        /// DirectX convention (green = -Y).
        #[arg(long)]
        directx: bool,
        /// Invert height (treat dark as high).
        #[arg(long)]
        invert: bool,
        /// Read height from this channel (0=R .. 3=A) instead of luma.
        #[arg(long)]
        channel: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Validate that a normal map holds unit, outward-facing vectors.
    Check {
        input: PathBuf,
        /// Allowed |length - 1| after decoding (8-bit quantisation needs ~0.01).
        #[arg(long, default_value_t = 0.03)]
        tolerance: f64,
        /// Allowed fraction of bad texels.
        #[arg(long, default_value_t = 0.0)]
        max_bad: f64,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Bake {
            input,
            output,
            strength,
            kernel,
            wrap,
            directx,
            invert,
            channel,
            json,
        } => {
            let img = load_png(&input)?;
            let h = Height::from_image(&img, channel);
            let (n, stats) = bake(
                &h,
                &BakeOptions {
                    strength,
                    kernel,
                    wrap,
                    directx,
                    invert,
                },
            )?;
            save_png(&output, &n)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                println!(
                    "baked {} -> {} ({}x{}): mean slope {:.2} deg, max {:.2} deg, {:.1}% flat",
                    input.display(),
                    output.display(),
                    stats.width,
                    stats.height,
                    stats.mean_slope_deg,
                    stats.max_slope_deg,
                    stats.flat_fraction * 100.0
                );
            }
            Ok(true)
        }
        Cmd::Check {
            input,
            tolerance,
            max_bad,
            json,
        } => {
            let img = load_png(&input)?;
            let r = check(&img, tolerance, max_bad);
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "{}: {} texels, {} non-unit, {} inward-facing, max |len-1| {:.4}, mean len {:.4} -> {}",
                    input.display(),
                    r.texels,
                    r.bad_length,
                    r.negative_z,
                    r.max_length_error,
                    r.mean_length,
                    if r.ok { "PASS" } else { "FAIL" }
                );
                if let Some((x, y)) = r.first_bad {
                    println!("  first bad texel at ({x}, {y})");
                }
            }
            Ok(r.ok)
        }
    }
}
