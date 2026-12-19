//! Pack sprites into an atlas (MaxRects) or slice a grid sprite sheet.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_graphics::common::{finish, load_png, save_png, write_text, ImageF};
use gdt_graphics::sprite_pack::{pack, slice, Grid, PackOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Pack a folder of PNG sprites into an atlas (MaxRects), or slice a grid sheet into frames",
    long_about = "pack: trims transparent borders, aliases duplicate sprites, packs with MaxRects \
best-short-side-fit into the smallest atlas that fits, with padding and edge extrusion; writes the \
atlas PNG and a JSON frame list.\nslice: cuts a grid sheet (cell size, margin, spacing) into frames, \
skipping empty cells.\n\n\
Exit codes: 0 ok, 1 sprites do not fit in --max-size / grid does not tile the sheet, 2 usage/IO error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pack all *.png files of a directory into one atlas.
    Pack {
        dir: PathBuf,
        /// Output atlas PNG (frames JSON is written next to it).
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 2)]
        padding: u32,
        /// Duplicate edge texels into the padding (<= padding).
        #[arg(long, default_value_t = 1)]
        extrude: u32,
        #[arg(long)]
        no_trim: bool,
        #[arg(long, default_value_t = 2048)]
        max_size: u32,
        /// Keep power-of-two atlas dimensions (otherwise crop to content).
        #[arg(long)]
        pot: bool,
        #[arg(long)]
        json: bool,
    },
    /// Slice a grid sprite sheet into frames.
    Slice {
        sheet: PathBuf,
        #[arg(long)]
        cell: String,
        #[arg(long, default_value_t = 0)]
        margin: u32,
        #[arg(long, default_value_t = 0)]
        spacing: u32,
        /// Frames JSON output path.
        #[arg(short, long)]
        output: PathBuf,
        /// Also export every non-empty cell as a PNG into this directory.
        #[arg(long)]
        export_dir: Option<PathBuf>,
        #[arg(long)]
        keep_empty: bool,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Pack {
            dir,
            output,
            padding,
            extrude,
            no_trim,
            max_size,
            pot,
            json,
        } => {
            let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
                .with_context(|| format!("reading {}", dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
                .collect();
            paths.sort();
            anyhow::ensure!(!paths.is_empty(), "no PNG files in {}", dir.display());
            let mut sprites = Vec::with_capacity(paths.len());
            for p in &paths {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("sprite")
                    .to_string();
                sprites.push((name, load_png(p)?));
            }
            let opt = PackOptions {
                padding,
                extrude,
                trim: !no_trim,
                max_size,
                pot,
                alpha_threshold: 0.0,
            };
            let Some(atlas) = pack(&sprites, &opt)? else {
                println!(
                    "FAIL: {} sprites do not fit in {max_size}x{max_size}",
                    sprites.len()
                );
                return Ok(false);
            };
            save_png(&output, &atlas.image)?;
            let json_path = output.with_extension("json");
            let doc = serde_json::json!({
                "meta": { "image": output.file_name().and_then(|s| s.to_str()), "size": atlas.size,
                          "padding": padding, "extrude": extrude, "occupancy": atlas.occupancy },
                "frames": atlas.frames,
            });
            write_text(&json_path, &serde_json::to_string_pretty(&doc)?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
            } else {
                let aliases = atlas.frames.iter().filter(|f| f.alias_of.is_some()).count();
                println!(
                    "packed {} sprites ({} duplicates aliased) into {}x{} ({:.1}% occupancy) -> {}, {}",
                    sprites.len(),
                    aliases,
                    atlas.size.w,
                    atlas.size.h,
                    atlas.occupancy * 100.0,
                    output.display(),
                    json_path.display()
                );
            }
            Ok(true)
        }
        Cmd::Slice {
            sheet,
            cell,
            margin,
            spacing,
            output,
            export_dir,
            keep_empty,
            json,
        } => {
            let (cw, ch) = cell
                .split_once('x')
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                .context("--cell must look like 16x16")?;
            let img = load_png(&sheet)?;
            let prefix = sheet
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("frame");
            let r = slice(
                &img,
                &Grid {
                    cell_w: cw,
                    cell_h: ch,
                    margin,
                    spacing,
                },
                prefix,
                keep_empty,
            )?;
            if let Some(d) = &export_dir {
                for f in &r.frames {
                    let mut out = ImageF::new(f.frame.w, f.frame.h);
                    for y in 0..f.frame.h {
                        for x in 0..f.frame.w {
                            out.set(x, y, img.get(f.frame.x + x, f.frame.y + y));
                        }
                    }
                    save_png(&d.join(format!("{}.png", f.name)), &out)?;
                }
            }
            write_text(&output, &serde_json::to_string_pretty(&r)?)?;
            let ok = r.leftover.w == 0 && r.leftover.h == 0 && r.columns > 0 && r.rows > 0;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "{}: {}x{} grid, {} frames, {} empty cells -> {}",
                    sheet.display(),
                    r.columns,
                    r.rows,
                    r.frames.len(),
                    r.empty_cells,
                    output.display()
                );
                if !ok {
                    println!(
                        "  FAIL: grid does not tile the {}x{} sheet ({}x{} px left over)",
                        img.width, img.height, r.leftover.w, r.leftover.h
                    );
                }
            }
            Ok(ok)
        }
    }
}
