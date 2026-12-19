//! Glyph / icon mask -> signed distance field PNG.

use clap::Parser;
use gdt_graphics::common::{finish, load_png, save_png};
use gdt_graphics::sdf::{build, Method, SdfOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Convert a glyph/icon PNG into a signed distance field (exact EDT or 8SSEDT)",
    long_about = "Thresholds alpha (or luma) into a mask, computes the signed Euclidean distance \
(exact Felzenszwalb-Huttenlocher transform or 8SSEDT), downsamples to --size and encodes \
0.5 - d / (2 * spread) so the edge sits at 128. Fails when the shape is closer to the image border \
than the spread, which clips the field.\n\n\
Exit codes: 0 ok, 1 field would be clipped (unless --allow-clip), 2 usage/IO error."
)]
struct Cli {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long, value_enum, default_value = "exact")]
    method: Method,
    /// Distance range in input pixels mapped to the full 0..1 output range (each side).
    #[arg(long, default_value_t = 8.0)]
    spread: f64,
    /// Output width in pixels (height keeps the aspect ratio).
    #[arg(long)]
    size: Option<u32>,
    #[arg(long, default_value_t = 0.5)]
    threshold: f32,
    /// Use luma instead of alpha to build the mask.
    #[arg(long)]
    luma: bool,
    /// Invert the mask.
    #[arg(long)]
    invert: bool,
    /// Do not fail when the shape is closer to the border than the spread.
    #[arg(long)]
    allow_clip: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let img = load_png(&cli.input)?;
    let opt = SdfOptions {
        method: cli.method,
        spread: cli.spread,
        out_width: cli.size,
        threshold: cli.threshold,
        use_luma: cli.luma,
        invert: cli.invert,
    };
    let (out, rep) = build(&img, &opt)?;
    save_png(&cli.output, &out)?;
    let ok = cli.allow_clip || !rep.clipped;
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "report": rep}))?
        );
    } else {
        println!(
            "{} ({}x{}) -> {} ({}x{}), {:?}: {:.1}% inside, max inside distance {:.1}px, border margin {:.0}px",
            cli.input.display(),
            rep.input.0,
            rep.input.1,
            cli.output.display(),
            rep.output.0,
            rep.output.1,
            cli.method,
            rep.inside_fraction * 100.0,
            rep.max_inside_distance,
            rep.border_margin
        );
        if rep.clipped {
            println!(
                "  {}: shape is {:.0}px from the border but spread is {}px; the field is clipped",
                if ok { "warning" } else { "FAIL" },
                rep.border_margin,
                cli.spread
            );
        }
    }
    Ok(ok)
}
