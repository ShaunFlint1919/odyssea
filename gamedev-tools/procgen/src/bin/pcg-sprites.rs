//! pcg-sprites: procedural mirrored pixel-art sprite sheets.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_procgen::cli::{exit_with, write_file, Outcome};
use gdt_procgen::rng::Rng;
use gdt_procgen::sprite::{generate, sheet, SpriteOptions, Template};
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate a PNG sheet of mirrored pixel-art sprites with outlines and shading.
///
/// Exit codes: 0 ok, 1 a sprite could not satisfy --min-fill/--connected or
/// sprites could not be made unique, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-sprites", version)]
struct Args {
    /// Built-in template: creature | ship | robot | random.
    #[arg(long, default_value = "creature")]
    template: String,
    /// Template file (left half): `.` empty `#` solid `?` body/empty `*` body/solid `o` body.
    #[arg(long)]
    template_file: Option<PathBuf>,
    /// Half-width/height for --template random.
    #[arg(long, default_value_t = 6)]
    half_width: usize,
    #[arg(long, default_value_t = 12)]
    height: usize,
    #[arg(short = 'n', long, default_value_t = 16)]
    count: usize,
    #[arg(long, default_value_t = 8)]
    cols: usize,
    #[arg(long, default_value_t = 4)]
    scale: usize,
    #[arg(long, default_value_t = 2)]
    pad: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 0.55)]
    fill: f64,
    #[arg(long, default_value_t = 0.15)]
    min_fill: f64,
    /// Allow sprites made of several disconnected pieces.
    #[arg(long)]
    allow_disconnected: bool,
    #[arg(long, default_value_t = 100)]
    attempts: usize,
    /// Comma-separated hex palette (e.g. "#d04648,#597dce,#6daa2c").
    #[arg(long)]
    palette: Option<String>,
    #[arg(long, default_value_t = 0.35)]
    shading: f64,
    /// Output PNG sheet.
    #[arg(long, default_value = "out/sprites.png")]
    out: PathBuf,
    #[arg(long)]
    json: bool,
}

fn parse_hex(s: &str) -> Result<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    anyhow::ensure!(h.len() == 6, "bad colour {s:?}");
    let v = u32::from_str_radix(h, 16).with_context(|| format!("bad colour {s:?}"))?;
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn run(a: Args) -> Result<Outcome> {
    anyhow::ensure!(
        a.scale >= 1 && a.count >= 1,
        "--scale and --count must be >= 1"
    );
    let palette = match &a.palette {
        Some(p) => p.split(',').map(parse_hex).collect::<Result<Vec<_>>>()?,
        None => vec![],
    };
    let opts = SpriteOptions {
        fill: a.fill,
        min_fill: a.min_fill,
        connected: !a.allow_disconnected,
        attempts: a.attempts,
        palette,
        shading: a.shading,
    };
    let fixed = match &a.template_file {
        Some(p) => Some(Template::parse(
            &std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?,
        )?),
        None if a.template == "random" => None,
        None => Some(Template::builtin(&a.template)?),
    };
    let base = Rng::new(a.seed);
    let mut sprites = Vec::with_capacity(a.count);
    let mut hashes = std::collections::HashSet::new();
    let mut stream = 0u64;
    let mut stats = Vec::new();
    while sprites.len() < a.count {
        if stream as usize > a.count * 20 {
            eprintln!(
                "pcg-sprites: could not produce {} distinct sprites",
                a.count
            );
            return Ok(Outcome::Fail);
        }
        let mut rng = base.fork(stream);
        stream += 1;
        let t = match &fixed {
            Some(t) => t.clone(),
            None => Template::random(a.half_width.max(2), a.height.max(3), &mut rng),
        };
        let s = match generate(&t, &opts, &mut rng) {
            Ok(s) => s,
            Err(gdt_procgen::Error::Constraint(m)) => {
                eprintln!("pcg-sprites: sprite {}: {m}", sprites.len());
                return Ok(Outcome::Fail);
            }
            Err(e) => return Err(e.into()),
        };
        if !hashes.insert(s.mask_hash) {
            continue;
        }
        stats.push(
            serde_json::json!({"index": sprites.len(), "stream": stream - 1, "w": s.w, "h": s.h,
            "fill_ratio": (s.fill_ratio * 1000.0).round() / 1000.0, "attempts": s.attempts}),
        );
        sprites.push(s);
    }
    let (w, h, img) = sheet(&sprites, a.cols, a.scale, a.pad);
    let mut png = Vec::new();
    image::RgbaImage::from_raw(w as u32, h as u32, img)
        .context("sheet buffer size")?
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    write_file(&a.out, &png).with_context(|| format!("writing {}", a.out.display()))?;
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "tool": "pcg-sprites", "seed": a.seed, "out": a.out, "sheet": [w, h], "sprites": stats
            }))?
        );
    } else {
        println!(
            "wrote {} sprites ({w}x{h}) to {}",
            sprites.len(),
            a.out.display()
        );
    }
    Ok(Outcome::Pass)
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
