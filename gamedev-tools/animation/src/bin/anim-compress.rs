//! anim-compress: error-bounded keyframe reduction + quantization.

use clap::{Parser, Subcommand};
use gdt_animation::bvh::{self, load_clip};
use gdt_animation::common::{load_structured, to_json_pretty, write_text};
use gdt_animation::compress::{self, CompressOptions, CompressedClip};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-compress",
    version,
    about = "Error-bounded keyframe reduction (per-channel RDP) and quantization, verified in world space"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compress a BVH/JSON clip. Exits 1 if the world-space bound cannot be met.
    Compress {
        input: PathBuf,
        /// Max world-space joint position error (skeleton units).
        #[arg(long, default_value_t = 0.5)]
        max_error: f64,
        /// Initial quantization bits per value.
        #[arg(long, default_value_t = 12)]
        bits: u32,
        /// Upper bound for bits when tightening.
        #[arg(long, default_value_t = 16)]
        max_bits: u32,
        #[arg(long, default_value_t = 8)]
        max_iterations: usize,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Expand a compressed clip back to a JSON clip or BVH.
    Decompress {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    match cli.cmd {
        Cmd::Compress {
            input,
            max_error,
            bits,
            max_bits,
            max_iterations,
            output,
            json,
        } => {
            let clip = load_clip(&input)?;
            let (cc, st) = compress::compress(
                &clip,
                &CompressOptions {
                    max_error,
                    bits,
                    max_bits,
                    max_iterations,
                },
            )?;
            if let Some(o) = &output {
                write_text(o, &serde_json::to_string(&cc)?)?;
            }
            if json {
                println!("{}", to_json_pretty(&st));
            } else {
                println!(
                    "compress {} -> {}",
                    input.display(),
                    output
                        .as_ref()
                        .map(|o| o.display().to_string())
                        .unwrap_or("(dry run)".into())
                );
                println!(
                    "  keys      {} / {} samples ({:.1}%)",
                    st.kept_keys,
                    st.total_samples,
                    100.0 * st.kept_keys as f64 / st.total_samples.max(1) as f64
                );
                println!(
                    "  size      {} -> {} bytes, ratio {:.2}:1 at {} bits",
                    st.original_bytes, st.compressed_bytes, st.ratio, st.bits
                );
                println!(
                    "  error     max {:.4} (bound {max_error}) at '{}' frame {}, mean {:.4}",
                    st.max_world_error, st.worst_joint, st.worst_frame, st.mean_world_error
                );
                println!(
                    "  iterations {} -> {}",
                    st.iterations,
                    if st.within_bound {
                        "OK"
                    } else {
                        "FAILED: bound not met"
                    }
                );
            }
            Ok(if st.within_bound { 0 } else { 1 })
        }
        Cmd::Decompress { input, output } => {
            let cc: CompressedClip = load_structured(&input)?;
            let clip = compress::decompress(&cc)?;
            let text = if output.extension().and_then(|e| e.to_str()) == Some("bvh") {
                bvh::write_bvh(&clip)
            } else {
                to_json_pretty(&clip)
            };
            write_text(&output, &text)?;
            println!("wrote {} ({} frames)", output.display(), clip.frames.len());
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-compress: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
