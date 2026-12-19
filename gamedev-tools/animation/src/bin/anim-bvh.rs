//! anim-bvh: inspect, convert, validate and synthesize BVH / JSON clips.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_animation::bvh::{self, ValidateOptions, WalkParams};
use gdt_animation::common::{to_json_pretty, write_text};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-bvh",
    version,
    about = "BVH parser: inspect skeletons, convert to the JSON clip format, validate, synthesize walk cycles"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print skeleton tree, frame count, fps and per-channel ranges.
    Info {
        input: PathBuf,
        #[arg(long)]
        json: bool,
        /// Also print every channel's min/max range.
        #[arg(long)]
        ranges: bool,
    },
    /// Convert between BVH and JSON clip (by output extension).
    Convert {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Check for NaNs, unparented/duplicate joints, bone-length drift, Euler jumps.
    Validate {
        input: PathBuf,
        /// Allowed relative bone-length drift (0.01 = 1%).
        #[arg(long, default_value_t = 0.01)]
        length_tol: f64,
        /// Frame-to-frame rotation change (deg) reported as a warning.
        #[arg(long, default_value_t = 90.0)]
        max_jump: f64,
        /// Treat warnings as failures.
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
    },
    /// Generate a procedural walk cycle with planted feet.
    Synth {
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 61)]
        frames: usize,
        #[arg(long, default_value_t = 30.0)]
        fps: f64,
        /// Seconds per gait cycle (two steps).
        #[arg(long, default_value_t = 1.0)]
        cycle: f64,
        /// Step length in units (cm).
        #[arg(long, default_value_t = 60.0)]
        step: f64,
        /// Extra root speed not matched by the legs (creates foot sliding).
        #[arg(long, default_value_t = 0.0)]
        slide_speed: f64,
        /// Seeded jitter (deg) on spine and arms.
        #[arg(long, default_value_t = 1.0)]
        noise: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    match cli.cmd {
        Cmd::Info {
            input,
            json,
            ranges,
        } => {
            let clip = bvh::load_clip(&input)?;
            let info = bvh::info(&clip);
            if json {
                println!("{}", to_json_pretty(&info));
                return Ok(0);
            }
            println!("clip      {}", info.name);
            println!(
                "joints    {} (depth {}), channels {}",
                info.joints, info.depth, info.channels
            );
            println!(
                "frames    {} @ {:.2} fps, {:.3} s",
                info.frames, info.fps, info.duration
            );
            println!("skeleton");
            for (i, j) in clip.joints.iter().enumerate() {
                let mut d = 0;
                let mut p = j.parent;
                while let Some(pi) = p {
                    d += 1;
                    p = clip.joints.get(pi).and_then(|x| x.parent);
                    if d > clip.joints.len() {
                        break;
                    }
                }
                println!(
                    "  {:>3} {}{} ({} ch, bone {:.2})",
                    i,
                    "  ".repeat(d),
                    j.name,
                    j.channels.len(),
                    j.offset.length()
                );
            }
            if ranges {
                println!("channel ranges");
                for r in &info.ranges {
                    println!(
                        "  {:<14} {:<10?} [{:>9.3}, {:>9.3}]",
                        r.joint, r.channel, r.min, r.max
                    );
                }
            }
            Ok(0)
        }
        Cmd::Convert { input, output } => {
            let clip = bvh::load_clip(&input)?;
            clip.check_structure()
                .context("clip is structurally invalid")?;
            let text = if output.extension().and_then(|e| e.to_str()) == Some("bvh") {
                bvh::write_bvh(&clip)
            } else {
                to_json_pretty(&clip)
            };
            write_text(&output, &text)?;
            println!(
                "wrote {} ({} joints, {} frames)",
                output.display(),
                clip.joints.len(),
                clip.frames.len()
            );
            Ok(0)
        }
        Cmd::Validate {
            input,
            length_tol,
            max_jump,
            strict,
            json,
        } => {
            let clip = bvh::load_clip(&input)?;
            let rep = bvh::validate(
                &clip,
                &ValidateOptions {
                    length_tolerance: length_tol,
                    max_rotation_jump: max_jump,
                },
            );
            if json {
                println!("{}", to_json_pretty(&rep));
            } else {
                println!(
                    "validate {} ({} joints, {} frames)",
                    input.display(),
                    clip.joints.len(),
                    clip.frames.len()
                );
                print!("{}", rep.render());
            }
            Ok(rep.exit_code(strict))
        }
        Cmd::Synth {
            output,
            frames,
            fps,
            cycle,
            step,
            slide_speed,
            noise,
            seed,
        } => {
            anyhow::ensure!(
                frames >= 2 && fps > 0.0 && cycle > 0.0 && step > 0.0,
                "frames>=2, fps/cycle/step > 0 required"
            );
            anyhow::ensure!(step < 120.0, "step must be < 120 for a 90-unit leg");
            let clip = bvh::synth_walk(&WalkParams {
                frames,
                fps,
                cycle,
                step,
                slide_speed,
                noise_deg: noise,
                seed,
            });
            let text = if output.extension().and_then(|e| e.to_str()) == Some("bvh") {
                bvh::write_bvh(&clip)
            } else {
                to_json_pretty(&clip)
            };
            write_text(&output, &text)?;
            println!("wrote {} ({frames} frames @ {fps} fps)", output.display());
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-bvh: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
