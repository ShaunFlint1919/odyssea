//! pcg-palette: perceptual (OKLCH) game palettes with hue-shifted ramps and checks.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, write_file, Outcome};
use gdt_procgen::palette::{generate, hex, measure, parse_hex, scheme, PaletteOptions};
use gdt_procgen::rng::Rng;
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate colour palettes from harmony schemes with pixel-art style ramps
/// (cool shadows, warm highlights), guaranteed perceptually distinct (OKLab ΔE)
/// with a minimum WCAG contrast; or check an existing hex palette.
///
/// Exit codes: 0 ok, 1 thresholds not met, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-palette", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Generate palettes.
    Gen {
        /// mono | complementary | analogous | triadic | split | tetradic.
        #[arg(long, default_value = "triadic")]
        scheme: String,
        #[arg(short = 'n', long, default_value_t = 4)]
        count: usize,
        #[arg(long, default_value_t = 5)]
        ramp: usize,
        #[arg(long, default_value_t = 0.08)]
        hue_shift: f64,
        #[arg(long, default_value_t = 0.14)]
        chroma: f64,
        #[arg(long, default_value_t = 0.03)]
        min_delta_e: f64,
        #[arg(long, default_value_t = 7.0)]
        min_contrast: f64,
        #[arg(long, default_value_t = 200)]
        attempts: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// PNG swatch sheet (one row per palette).
        #[arg(long)]
        png: Option<PathBuf>,
        /// GIMP .gpl palette file (all palettes concatenated).
        #[arg(long)]
        gpl: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check a palette file (hex colours, one per line or whitespace separated).
    Check {
        file: PathBuf,
        #[arg(long, default_value_t = 0.03)]
        min_delta_e: f64,
        #[arg(long, default_value_t = 4.5)]
        min_contrast: f64,
        #[arg(long)]
        json: bool,
    },
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Gen {
            scheme: sc,
            count,
            ramp,
            hue_shift,
            chroma,
            min_delta_e,
            min_contrast,
            attempts,
            seed,
            png,
            gpl,
            json,
            out,
        } => {
            anyhow::ensure!(
                (1..=16).contains(&ramp) && count >= 1,
                "--ramp must be 1..=16 and --count >= 1"
            );
            let o = PaletteOptions {
                offsets: scheme(&sc)?,
                ramp,
                hue_shift,
                chroma,
                min_delta_e,
                min_contrast,
                attempts,
            };
            let base = Rng::new(seed);
            let mut pals = Vec::with_capacity(count);
            for i in 0..count {
                match generate(&o, &mut base.fork(i as u64)) {
                    Ok(p) => pals.push(p),
                    Err(gdt_procgen::Error::Constraint(m)) => {
                        eprintln!("pcg-palette: palette {i}: {m}");
                        return Ok(Outcome::Fail);
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            if let Some(p) = &png {
                let cell = 24u32;
                let cols = pals
                    .iter()
                    .map(|p| p.ramps.iter().map(|r| r.len()).sum::<usize>())
                    .max()
                    .unwrap_or(1) as u32;
                let flat: Vec<Vec<[u8; 3]>> = pals
                    .iter()
                    .map(|p| {
                        p.ramps
                            .iter()
                            .flatten()
                            .map(|h| parse_hex(h))
                            .collect::<std::result::Result<_, _>>()
                    })
                    .collect::<std::result::Result<_, _>>()?;
                let img =
                    image::RgbaImage::from_fn(cols * cell, pals.len() as u32 * cell, |x, y| {
                        match flat[(y / cell) as usize].get((x / cell) as usize) {
                            Some(c) => image::Rgba([c[0], c[1], c[2], 255]),
                            None => image::Rgba([0, 0, 0, 0]),
                        }
                    });
                let mut bytes = Vec::new();
                img.write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )?;
                write_file(p, &bytes)?;
            }
            if let Some(p) = &gpl {
                let mut s = format!(
                    "GIMP Palette\nName: pcg-palette {sc} seed {seed}\nColumns: {ramp}\n#\n"
                );
                for (i, pal) in pals.iter().enumerate() {
                    for (r, rp) in pal.ramps.iter().enumerate() {
                        for (k, h) in rp.iter().enumerate() {
                            let c = parse_hex(h)?;
                            s.push_str(&format!(
                                "{:3} {:3} {:3}\tp{i}r{r}s{k}\n",
                                c[0], c[1], c[2]
                            ));
                        }
                    }
                }
                write_file(p, s.as_bytes())?;
            }
            let text = if json {
                serde_json::to_string_pretty(
                    &serde_json::json!({"tool": "pcg-palette", "seed": seed, "scheme": sc, "palettes": pals}),
                )? + "\n"
            } else {
                let mut s = String::new();
                for (i, p) in pals.iter().enumerate() {
                    let ramps: Vec<String> = p.ramps.iter().map(|r| r.join(" ")).collect();
                    s.push_str(&format!(
                        "palette {i} (hue {}, ΔE {}, contrast {}): {}\n",
                        p.base_hue,
                        p.min_delta_e,
                        p.contrast,
                        ramps.join(" | ")
                    ));
                }
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(Outcome::Pass)
        }
        Cmd::Check {
            file,
            min_delta_e,
            min_contrast,
            json,
        } => {
            let t = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            let cols: Vec<[u8; 3]> = t
                .split_whitespace()
                .filter(|w| w.starts_with('#') && w.len() == 7)
                .map(parse_hex)
                .collect::<std::result::Result<_, _>>()?;
            anyhow::ensure!(cols.len() >= 2, "need at least two #rrggbb colours");
            let (de, ct) = measure(&cols);
            let mut fails = Vec::new();
            if de < min_delta_e {
                fails.push(format!("min ΔE {de:.4} < {min_delta_e}"));
            }
            if ct < min_contrast {
                fails.push(format!("contrast {ct:.2} < {min_contrast}"));
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"tool": "pcg-palette", "ok": fails.is_empty(), "colors": cols.iter().map(|&c| hex(c)).collect::<Vec<_>>(), "min_delta_e": de, "contrast": ct, "failures": fails})
                    )?
                );
            } else {
                println!("{} colours, min ΔE {de:.4}, contrast {ct:.2}", cols.len());
                for f in &fails {
                    println!("fail: {f}");
                }
                println!("{}", if fails.is_empty() { "OK" } else { "FAIL" });
            }
            Ok(Outcome::from_ok(fails.is_empty()))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
