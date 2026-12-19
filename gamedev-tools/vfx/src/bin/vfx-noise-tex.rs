//! vfx-noise-tex: tileable noise texture generator (value/Perlin/Worley/
//! cells + fBm) with RGBA channel packing and a seam-quality check.

use anyhow::Result;
use clap::Parser;
use gdt_vfx::img::save_rgba;
use gdt_vfx::noisetex::{generate, stats, ChannelSpec};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "vfx-noise-tex",
    version,
    about = "Generate tileable noise textures and packed RGBA noise maps"
)]
struct Cli {
    /// Texture size (square, px).
    #[arg(long, default_value_t = 256)]
    size: u32,
    /// Channel spec kind:cells[:octaves[:gain]] (kinds: value, perlin, worley, cells; prefix ! to invert).
    /// Repeat up to 4 times to pack R,G,B,A.
    #[arg(long = "channel", required = true)]
    channels: Vec<String>,
    #[arg(long, default_value_t = 1)]
    seed: u32,
    /// Disable the periodic lattice (texture will not tile).
    #[arg(long)]
    no_tile: bool,
    /// Output PNG.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Fail if any channel's seam/interior difference ratio exceeds this.
    #[arg(long)]
    max_seam_ratio: Option<f32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-noise-tex: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    anyhow::ensure!((1..=8192).contains(&cli.size), "--size must be 1..=8192");
    let specs = cli
        .channels
        .iter()
        .map(|s| ChannelSpec::parse(s))
        .collect::<gdt_vfx::Result<Vec<_>>>()?;
    let t0 = Instant::now();
    let data = generate(cli.size, &specs, cli.seed, !cli.no_tile)?;
    let secs = t0.elapsed().as_secs_f64();
    eprintln!(
        "vfx-noise-tex: {}x{} x{} channels in {:.3}s ({:.1} Mtexel/s)",
        cli.size,
        cli.size,
        specs.len(),
        secs,
        (cli.size as f64).powi(2) * specs.len() as f64 / secs.max(1e-9) / 1e6
    );
    if let Some(p) = &cli.out {
        save_rgba(p, cli.size, cli.size, &data)?;
    }
    let names = ["r", "g", "b", "a"];
    let st: Vec<_> = (0..specs.len())
        .map(|c| stats(&data, cli.size, c))
        .collect();
    let bad: Vec<usize> = match cli.max_seam_ratio {
        Some(m) => (0..st.len()).filter(|&c| st[c].seam_ratio > m).collect(),
        None => Vec::new(),
    };
    let pass = bad.is_empty();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "size": cli.size, "tile": !cli.no_tile, "channels": specs, "stats": st,
                "failing_channels": bad.iter().map(|&c| names[c]).collect::<Vec<_>>(), "pass": pass,
            }))?
        );
    } else {
        for (c, s) in st.iter().enumerate() {
            let ch = if specs.len() == 1 { "rgb" } else { names[c] };
            println!(
                "{ch:<3} {:?} cells {} oct {}: min {} max {} mean {:.1} seam {:.2} interior {:.2} ratio {:.2}{}",
                specs[c].kind,
                specs[c].cells,
                specs[c].octaves,
                s.min,
                s.max,
                s.mean,
                s.seam,
                s.interior,
                s.seam_ratio,
                if bad.contains(&c) { "  FAIL (not seamless)" } else { "" }
            );
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
