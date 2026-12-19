//! BC1/BC3 (DXT1/DXT5) encoder and decoder with DDS output and PSNR.

use clap::{Parser, Subcommand, ValueEnum};
use gdt_assets3d::bc1::{decode_image, encode_image, read_dds, write_dds, BcFormat, Method};
use gdt_assets3d::common::{
    finish, fnv1a64, load_png, print_json, quality, read_bytes, save_png, write_bytes,
};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    version,
    about = "BC1/BC3 (DXT1/DXT5) block compression to DDS, with PSNR reports",
    long_about = "encode: PNG -> DDS using a principal-axis range fit or an exhaustive integer cluster fit \
(squish-style, all 969 ordered 4-cluster splits); BC1 switches to 3-colour+transparent mode for \
pixels with alpha < 128; BC3 adds an 8-byte alpha block trying both interpolation modes.\n\
decode: DDS -> PNG.\n\n\
Exit codes: 0 ok, 1 PSNR below --min-psnr, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Fmt {
    Bc1,
    Bc3,
}

#[derive(Clone, Copy, ValueEnum)]
enum Meth {
    Range,
    Cluster,
    /// Unoptimised cluster-fit search (same output; benchmark baseline).
    ClusterRef,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compress a PNG into a DDS file.
    Encode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, value_enum, default_value = "bc1")]
        format: Fmt,
        #[arg(long, value_enum, default_value = "cluster")]
        method: Meth,
        /// Fail when RGB PSNR (dB) is below this.
        #[arg(long)]
        min_psnr: Option<f64>,
        /// Also write the decoded result as PNG.
        #[arg(long)]
        decoded: Option<PathBuf>,
        /// Encode N times and report the best time (benchmarking).
        #[arg(long, default_value_t = 1)]
        repeat: u32,
        #[arg(long)]
        json: bool,
    },
    /// Decompress a DDS (DXT1/DXT5) into a PNG.
    Decode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
}

#[derive(Serialize)]
struct EncodeReport {
    input: String,
    width: u32,
    height: u32,
    format: BcFormat,
    method: Method,
    bytes: usize,
    bits_per_pixel: f64,
    psnr_rgb: f64,
    psnr_alpha: f64,
    best_ms: f64,
    mpix_per_s: f64,
    hash: String,
    pass: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Encode {
            input,
            output,
            format,
            method,
            min_psnr,
            decoded,
            repeat,
            json,
        } => {
            let img = load_png(&input)?;
            let fmt = match format {
                Fmt::Bc1 => BcFormat::Bc1,
                Fmt::Bc3 => BcFormat::Bc3,
            };
            let m = match method {
                Meth::Range => Method::Range,
                Meth::Cluster => Method::Cluster,
                Meth::ClusterRef => Method::ClusterReference,
            };
            let mut best = f64::MAX;
            let mut data = Vec::new();
            for _ in 0..repeat.max(1) {
                let t = Instant::now();
                data = encode_image(&img, fmt, m);
                best = best.min(t.elapsed().as_secs_f64());
            }
            write_bytes(&output, &write_dds(img.width, img.height, fmt, &data))?;
            let dec = decode_image(&data, img.width, img.height, fmt)?;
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
                format: fmt,
                method: m,
                bytes: data.len(),
                bits_per_pixel: data.len() as f64 * 8.0 / px,
                psnr_rgb: q.psnr_rgb,
                psnr_alpha: q.psnr_alpha,
                best_ms: best * 1e3,
                mpix_per_s: px / best / 1e6,
                hash: format!("{:016x}", fnv1a64(&data)),
                pass,
            };
            if json {
                print_json(&r);
            } else {
                println!(
                    "{} {}x{} {:?}/{:?}: {} bytes ({:.1} bpp)  PSNR rgb {:.2} dB alpha {:.2} dB  {:.1} ms ({:.2} MPix/s)  hash {}{}",
                    r.input, r.width, r.height, r.format, r.method, r.bytes, r.bits_per_pixel, r.psnr_rgb,
                    r.psnr_alpha, r.best_ms, r.mpix_per_s, r.hash,
                    if pass { "" } else { "  FAIL: below --min-psnr" }
                );
            }
            Ok(pass)
        }
        Cmd::Decode { input, output } => {
            let bytes = read_bytes(&input)?;
            let (w, h, fmt, data) = read_dds(&bytes)?;
            let img = decode_image(data, w, h, fmt)?;
            save_png(&output, &img)?;
            println!(
                "{} {w}x{h} {fmt:?} -> {}",
                input.display(),
                output.display()
            );
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
