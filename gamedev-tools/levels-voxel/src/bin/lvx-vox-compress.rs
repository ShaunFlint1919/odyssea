use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::common::{to_json, Chunk};
use gdt_levels_voxel::vox_compress;

/// Voxel chunk compression benchmark: raw, RLE, palette + bit packing, sparse voxel
/// octree, deflate and RLE + deflate. Every codec is decoded and compared with the input.
/// Exit codes: 0 all round trips ok, 1 a round trip failed, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-vox-compress", version)]
struct Args {
    /// LVXC chunk files.
    #[arg(required = true)]
    chunks: Vec<PathBuf>,
    /// Timing iterations per codec (0 = sizes only, deterministic output).
    #[arg(long, default_value_t = 0)]
    iters: usize,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let mut ok = true;
    let mut reports = Vec::new();
    for path in &a.chunks {
        let c = Chunk::load(path)?;
        let res = vox_compress::bench(&c, a.iters)?;
        ok &= res.iter().all(|r| r.roundtrip_ok);
        if !a.json {
            println!(
                "{} ({}x{}x{}, {} voxels)",
                path.display(),
                c.sx,
                c.sy,
                c.sz,
                c.len()
            );
            println!(
                "  {:<12} {:>9} {:>8} {:>8} {:>11} {:>11}  rt",
                "codec", "bytes", "ratio", "bits/vx", "enc us", "dec us"
            );
            for r in &res {
                let t = |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "-".into());
                println!(
                    "  {:<12} {:>9} {:>8.2} {:>8.3} {:>11} {:>11}  {}",
                    r.codec,
                    r.bytes,
                    r.ratio,
                    r.bits_per_voxel,
                    t(r.encode_us),
                    t(r.decode_us),
                    if r.roundtrip_ok { "ok" } else { "FAIL" }
                );
            }
        }
        reports.push(serde_json::json!({"chunk": path.display().to_string(), "voxels": c.len(), "codecs": res}));
    }
    if a.json {
        print!(
            "{}",
            to_json(&serde_json::json!({"ok": ok, "chunks": reports}))
        );
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-vox-compress: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
