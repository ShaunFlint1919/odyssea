//! ETC1/ETC2 RGB encoder and decoder with KTX output and PSNR.

use clap::{Parser, Subcommand};
use gdt_assets3d::common::{
    finish, fnv1a64, load_png, print_json, quality, read_bytes, save_png, write_bytes,
};
use gdt_assets3d::etc2::{
    decode_image, encode_image, read_ktx1, write_ktx1, EtcOptions, ModeStats,
    GL_COMPRESSED_RGB8_ETC2, GL_ETC1_RGB8,
};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    version,
    about = "ETC1/ETC2 RGB block compression to KTX, with PSNR reports",
    long_about = "encode: PNG -> KTX 1.1 using ETC1 individual/differential modes in both flip \
orientations with a +-1 base-colour search over all 8 intensity tables, plus the ETC2 planar mode \
(least-squares plane). --etc1 restricts output to ETC1. decode: KTX -> PNG (all ETC2 RGB modes \
including T and H) with a per-mode block histogram.\n\n\
Exit codes: 0 ok, 1 PSNR below --min-psnr, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compress a PNG into a KTX file.
    Encode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// ETC1-compatible output (no planar mode).
        #[arg(long)]
        etc1: bool,
        /// Skip the +-1 base colour search.
        #[arg(long)]
        fast: bool,
        /// Use the unoptimised search (same output; benchmark baseline).
        #[arg(long)]
        reference: bool,
        #[arg(long)]
        min_psnr: Option<f64>,
        #[arg(long)]
        decoded: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        repeat: u32,
        #[arg(long)]
        json: bool,
    },
    /// Decompress a KTX (ETC1/ETC2 RGB) into a PNG.
    Decode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct EncodeReport {
    input: String,
    width: u32,
    height: u32,
    etc2: bool,
    bytes: usize,
    psnr_rgb: f64,
    best_ms: f64,
    mpix_per_s: f64,
    modes: ModeStats,
    hash: String,
    pass: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Encode {
            input,
            output,
            etc1,
            reference,
            fast,
            min_psnr,
            decoded,
            repeat,
            json,
        } => {
            let mut img = load_png(&input)?;
            for p in img.data.chunks_mut(4) {
                p[3] = 255; // ETC RGB ignores alpha
            }
            let opts = EtcOptions {
                etc2: !etc1,
                refine: !fast,
                reference,
            };
            let mut best = f64::MAX;
            let mut data = Vec::new();
            for _ in 0..repeat.max(1) {
                let t = Instant::now();
                data = encode_image(&img, opts);
                best = best.min(t.elapsed().as_secs_f64());
            }
            let fmt = if etc1 {
                GL_ETC1_RGB8
            } else {
                GL_COMPRESSED_RGB8_ETC2
            };
            write_bytes(&output, &write_ktx1(img.width, img.height, fmt, &data))?;
            let (dec, modes) = decode_image(&data, img.width, img.height)?;
            if let Some(p) = decoded {
                save_png(&p, &dec)?;
            }
            let q = quality(&img, &dec)?;
            let pass = min_psnr.is_none_or(|m| q.psnr_rgb >= m);
            let px = img.width as f64 * img.height as f64;
            let r = EncodeReport {
                input: input.display().to_string(),
                width: img.width,
                height: img.height,
                etc2: !etc1,
                bytes: data.len(),
                psnr_rgb: q.psnr_rgb,
                best_ms: best * 1e3,
                mpix_per_s: px / best / 1e6,
                modes,
                hash: format!("{:016x}", fnv1a64(&data)),
                pass,
            };
            if json {
                print_json(&r);
            } else {
                println!(
                    "{} {}x{} {}: {} bytes  PSNR {:.2} dB  {:.1} ms ({:.2} MPix/s)  modes I/D/P {}/{}/{}  hash {}{}",
                    r.input, r.width, r.height, if r.etc2 { "ETC2" } else { "ETC1" }, r.bytes, r.psnr_rgb,
                    r.best_ms, r.mpix_per_s, r.modes.individual, r.modes.differential, r.modes.planar, r.hash,
                    if pass { "" } else { "  FAIL: below --min-psnr" }
                );
            }
            Ok(pass)
        }
        Cmd::Decode {
            input,
            output,
            json,
        } => {
            let bytes = read_bytes(&input)?;
            let (w, h, fmt, data) = read_ktx1(&bytes)?;
            let (img, modes) = decode_image(data, w, h)?;
            save_png(&output, &img)?;
            if json {
                print_json(
                    &serde_json::json!({"width": w, "height": h, "gl_internal_format": fmt, "modes": modes}),
                );
            } else {
                println!(
                    "{} {w}x{h} fmt {fmt:#x} -> {}  modes {:?}",
                    input.display(),
                    output.display(),
                    modes
                );
            }
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
