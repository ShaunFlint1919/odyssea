//! Bitmap font builder (variable width + kerning) and text-fits-box checker.

use clap::{Args, Parser, Subcommand};
use gdt_retro::common::{emit, finish, load_png, read_text, save_png, write_bytes};
use gdt_retro::font::{build, fit, load_metrics, render, to_bin, Font, Metrics};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Build a variable-width bitmap font from a PNG glyph grid (explicit + profile-based auto kerning) and check that text fits a box",
    long_about = "build: trims each grid cell to its inked columns, applies kerning (TOML pairs and/or --auto-kern) \
and writes an RFNT binary.\n\
fit: word-wraps text with the font's real metrics and checks it fits WxH pixels; --render draws a preview.\n\n\
Exit codes: 0 ok, 1 text does not fit / glyphs missing / required glyphs absent, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct FontArgs {
    /// Glyph grid PNG.
    font: PathBuf,
    #[arg(long, default_value_t = 8)]
    cell_w: usize,
    #[arg(long, default_value_t = 8)]
    cell_h: usize,
    /// Character code of the first cell.
    #[arg(long, default_value_t = 32)]
    first: u8,
    /// Metrics/kerning TOML (spacing, space_width, line_height, [[kern]] pair/adjust).
    #[arg(long)]
    metrics: Option<PathBuf>,
    /// Derive kerning pairs from glyph ink profiles.
    #[arg(long)]
    auto_kern: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build the binary font.
    Build {
        #[command(flatten)]
        f: FontArgs,
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Fail unless every one of these characters has a glyph.
        #[arg(long)]
        require: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Check that text fits a box.
    Fit {
        #[command(flatten)]
        f: FontArgs,
        /// Text to check (use --text-file for longer text).
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        text_file: Option<PathBuf>,
        /// Box size as WxH pixels.
        #[arg(long = "box", default_value = "128x32")]
        box_size: String,
        /// Draw the wrapped text into a PNG.
        #[arg(long)]
        render: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn load_font(a: &FontArgs) -> anyhow::Result<Font> {
    let m = match &a.metrics {
        Some(p) => load_metrics(&read_text(p)?, &p.display().to_string())?,
        None => Metrics::default(),
    };
    Ok(build(
        &load_png(&a.font)?,
        a.cell_w,
        a.cell_h,
        a.first,
        &m,
        a.auto_kern,
    )?)
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Build {
            f,
            output,
            require,
            json,
        } => {
            let font = load_font(&f)?;
            let bin = to_bin(&font);
            if let Some(o) = &output {
                write_bytes(o, &bin)?;
            }
            let missing: Vec<char> = require
                .as_deref()
                .unwrap_or("")
                .chars()
                .filter(|c| font.resolve(*c).is_none())
                .collect();
            let present = font.glyphs.iter().filter(|g| g.is_some()).count();
            let widths: Vec<usize> = font.glyphs.iter().flatten().map(|g| g.width).collect();
            let ok = missing.is_empty();
            let v = serde_json::json!({
                "glyphs": font.glyphs.len(), "present": present, "first": font.first,
                "min_width": widths.iter().min(), "max_width": widths.iter().max(),
                "kern_pairs": font.kern.len(), "bytes": bin.len(), "missing_required": missing, "ok": ok,
            });
            emit(json, &v, || {
                let mut s = format!(
                    "{} cells, {} glyphs present, widths {}..{}, {} kerning pairs, {} bytes\n",
                    font.glyphs.len(),
                    present,
                    widths.iter().min().unwrap_or(&0),
                    widths.iter().max().unwrap_or(&0),
                    font.kern.len(),
                    bin.len()
                );
                if !ok {
                    s.push_str(&format!("FAIL: missing required glyphs {missing:?}\n"));
                } else {
                    s.push_str("OK\n");
                }
                s
            });
            Ok(ok)
        }
        Cmd::Fit {
            f,
            text,
            text_file,
            box_size,
            render: out,
            json,
        } => {
            let font = load_font(&f)?;
            let text = match (text, text_file) {
                (Some(t), _) => t,
                (None, Some(p)) => read_text(&p)?.trim_end().to_string(),
                (None, None) => anyhow::bail!("give --text or --text-file"),
            };
            let (w, h) = box_size
                .split_once('x')
                .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
                .ok_or_else(|| anyhow::anyhow!("--box must look like 128x32"))?;
            let r = fit(&font, &text, w, h);
            if let Some(p) = &out {
                save_png(
                    p,
                    &render(&font, &r, [240, 236, 220, 255], [24, 20, 40, 255]),
                )?;
            }
            emit(json, &r, || {
                let mut s = format!(
                    "box {}x{}, needs {} px high for {} lines\n",
                    r.box_w,
                    r.box_h,
                    r.needed_h,
                    r.lines.len()
                );
                for (l, wd) in r.lines.iter().zip(&r.line_widths) {
                    s.push_str(&format!("  [{wd:>3}px] {l}\n"));
                }
                if !r.missing.is_empty() {
                    s.push_str(&format!("FAIL: missing glyphs {:?}\n", r.missing));
                }
                if !r.overflow_words.is_empty() {
                    s.push_str(&format!(
                        "FAIL: words wider than the box {:?}\n",
                        r.overflow_words
                    ));
                }
                if r.needed_h > r.box_h {
                    s.push_str("FAIL: text is taller than the box\n");
                }
                if r.fits {
                    s.push_str("OK\n");
                }
                s
            });
            Ok(r.fits)
        }
    }
}
