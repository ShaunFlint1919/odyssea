//! Median-cut palette quantiser with dithering, and palette compliance check.

use clap::{Parser, Subcommand};
use gdt_graphics::common::{finish, load_png, save_png, write_text};
use gdt_graphics::palette::{check, load_palette, median_cut, remap, to_hex, Dither};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Quantise images to a palette (median cut + Floyd-Steinberg/ordered dither) or check palette compliance",
    long_about = "quantize: builds a K-colour palette with median cut (or uses --palette), remaps the \
image with optional dithering, writes the PNG and a .hex palette, reports MSE/PSNR.\n\
check: verifies every opaque pixel of a pixel-art asset uses a colour of the given palette \
(.hex, GIMP .gpl, or JSON array of hex strings).\n\n\
Exit codes: 0 ok, 1 off-palette pixels found, 2 usage/IO error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Reduce an image to a palette.
    Quantize {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Number of colours for median cut.
        #[arg(short, long, default_value_t = 16)]
        colors: usize,
        /// Use a fixed palette instead of median cut.
        #[arg(long)]
        palette: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "floyd-steinberg")]
        dither: Dither,
        /// Dither strength (0..1).
        #[arg(long, default_value_t = 1.0)]
        strength: f32,
        /// Pixels with alpha <= this become fully transparent.
        #[arg(long, default_value_t = 0.5)]
        alpha_cutoff: f32,
        /// Where to write the palette (.hex); defaults next to the output.
        #[arg(long)]
        palette_out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Check that an image only uses palette colours.
    Check {
        input: PathBuf,
        #[arg(long)]
        palette: PathBuf,
        /// Per-channel tolerance in 0..255 units.
        #[arg(long, default_value_t = 0)]
        tolerance: u8,
        #[arg(long, default_value_t = 0.5)]
        alpha_cutoff: f32,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Quantize {
            input,
            output,
            colors,
            palette,
            dither,
            strength,
            alpha_cutoff,
            palette_out,
            json,
        } => {
            anyhow::ensure!((1..=256).contains(&colors), "--colors must be 1..=256");
            let img = load_png(&input)?;
            let pal = match &palette {
                Some(p) => load_palette(p)?,
                None => median_cut(&img, colors, alpha_cutoff),
            };
            let (out, stats) = remap(&img, &pal, dither, strength.clamp(0.0, 1.0), alpha_cutoff);
            save_png(&output, &out)?;
            let pal_path = palette_out.unwrap_or_else(|| output.with_extension("hex"));
            let hex: Vec<String> = pal.iter().map(|c| to_hex(*c)).collect();
            write_text(&pal_path, &(hex.join("\n") + "\n"))?;
            if json {
                let v = serde_json::json!({"palette": hex, "stats": stats, "dither": dither});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{} -> {}: {} colours, {:?} dither, MSE {:.5}, PSNR {:.2} dB, palette -> {}",
                    input.display(),
                    output.display(),
                    stats.colors,
                    dither,
                    stats.mse,
                    stats.psnr_db,
                    pal_path.display()
                );
                println!("  {}", hex.join(" "));
            }
            Ok(true)
        }
        Cmd::Check {
            input,
            palette,
            tolerance,
            alpha_cutoff,
            json,
        } => {
            let img = load_png(&input)?;
            let pal = load_palette(&palette)?;
            let r = check(&img, &pal, tolerance, alpha_cutoff);
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "{}: {} opaque pixels, {} off-palette ({} palette colours) -> {}",
                    input.display(),
                    r.opaque_pixels,
                    r.off_palette,
                    pal.len(),
                    if r.ok { "PASS" } else { "FAIL" }
                );
                if let Some((x, y)) = r.first_offender {
                    println!(
                        "  first offender at ({x}, {y}); colours: {}",
                        r.unique_off_palette.join(" ")
                    );
                }
            }
            Ok(r.ok)
        }
    }
}
