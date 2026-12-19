//! Retro compression codecs (RLE, LZSS, Huffman) with cost estimates.

use clap::{Parser, Subcommand};
use gdt_retro::common::{emit, finish, read_bytes, write_bytes};
use gdt_retro::compress::{bench, pack, synthetic, unpack, Codec};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Pack/unpack data with retro codecs (RLE, small-window LZSS, canonical Huffman) and compare ratio vs decode cost",
    long_about = "pack: compress with one codec, or 'best' (smallest); every result is decoded and verified.\n\
unpack: decode an RZ container.\n\
bench: ratio and estimated decode cycles for every codec, with an optional byte budget.\n\n\
Exit codes: 0 ok, 1 budget exceeded / round-trip failure, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compress a file.
    Pack {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// stored | rle | lz | huff | best
        #[arg(long, default_value = "best")]
        codec: String,
        /// LZ window in bytes (rounded up to a power of two, 16..=65536).
        #[arg(long, default_value_t = 256)]
        window: usize,
        /// Fail if the packed size exceeds this many bytes.
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Decompress an RZ container.
    Unpack {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Compare all codecs on a file (or synthetic data when no file is given).
    Bench {
        input: Option<PathBuf>,
        /// Bytes of synthetic level-like data when no input is given.
        #[arg(long, default_value_t = 8192)]
        synthetic: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 256)]
        window: usize,
        /// CPU cycles available per frame, to express decode time in frames.
        #[arg(long, default_value_t = 29780)]
        frame_cycles: u64,
        /// Fail unless the best codec fits in this many bytes.
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct PackReport {
    codec: Codec,
    input_bytes: usize,
    packed_bytes: usize,
    ratio: f32,
    decode_cycles: u64,
    budget: Option<usize>,
    ok: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn check_window(w: usize) -> anyhow::Result<()> {
    anyhow::ensure!((16..=65536).contains(&w), "window must be 16..=65536");
    Ok(())
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Pack {
            input,
            output,
            codec,
            window,
            budget,
            json,
        } => {
            check_window(window)?;
            let d = read_bytes(&input)?;
            let candidates = if codec == "best" {
                vec![Codec::Stored, Codec::Rle, Codec::Lz, Codec::Huff]
            } else {
                vec![Codec::parse(&codec)?]
            };
            let packed = candidates
                .into_iter()
                .map(|c| pack(&d, c, window))
                .min_by_key(|p| p.len())
                .unwrap_or_default();
            let (back, used, cycles) = unpack(&packed)?;
            anyhow::ensure!(back == d, "internal error: round-trip mismatch");
            write_bytes(&output, &packed)?;
            let ok = budget.is_none_or(|b| packed.len() <= b);
            let r = PackReport {
                codec: used,
                input_bytes: d.len(),
                packed_bytes: packed.len(),
                ratio: packed.len() as f32 / d.len().max(1) as f32,
                decode_cycles: cycles,
                budget,
                ok,
            };
            emit(json, &r, || {
                format!(
                    "{:?}: {} -> {} bytes ({:.1}%), ~{} decode cycles{}\n",
                    r.codec,
                    r.input_bytes,
                    r.packed_bytes,
                    r.ratio * 100.0,
                    r.decode_cycles,
                    match budget {
                        Some(b) if !ok => format!("\nFAIL: exceeds budget of {b} bytes"),
                        _ => String::new(),
                    }
                )
            });
            Ok(ok)
        }
        Cmd::Unpack {
            input,
            output,
            json,
        } => {
            let (d, codec, cycles) = unpack(&read_bytes(&input)?)?;
            write_bytes(&output, &d)?;
            let v = serde_json::json!({"codec": codec, "bytes": d.len(), "decode_cycles": cycles});
            emit(json, &v, || {
                format!("{codec:?}: {} bytes, ~{cycles} decode cycles\n", d.len())
            });
            Ok(true)
        }
        Cmd::Bench {
            input,
            synthetic: n,
            seed,
            window,
            frame_cycles,
            budget,
            json,
        } => {
            check_window(window)?;
            let d = match &input {
                Some(p) => read_bytes(p)?,
                None => synthetic(n, seed),
            };
            let rows = bench(&d, window, frame_cycles)?;
            let best = rows
                .iter()
                .min_by_key(|r| r.packed_bytes)
                .map(|r| r.packed_bytes)
                .unwrap_or(0);
            let ok = rows.iter().all(|r| r.roundtrip_ok) && budget.is_none_or(|b| best <= b);
            let v = serde_json::json!({"input_bytes": d.len(), "rows": rows, "best_bytes": best, "budget": budget, "ok": ok});
            emit(json, &v, || {
                let mut s = format!(
                    "{} input bytes\n{:<8} {:>8} {:>7} {:>10} {:>7}\n",
                    d.len(),
                    "codec",
                    "bytes",
                    "ratio",
                    "cycles",
                    "frames"
                );
                for r in &rows {
                    s.push_str(&format!(
                        "{:<8} {:>8} {:>6.1}% {:>10} {:>7.2}{}\n",
                        format!("{:?}", r.codec).to_lowercase(),
                        r.packed_bytes,
                        r.ratio * 100.0,
                        r.decode_cycles,
                        r.decode_frames,
                        if r.roundtrip_ok {
                            ""
                        } else {
                            "  ROUND-TRIP FAILED"
                        }
                    ));
                }
                s.push_str(if ok {
                    "OK\n"
                } else {
                    "FAIL: best codec exceeds budget\n"
                });
                s
            });
            Ok(ok)
        }
    }
}
