//! PNG -> deduplicated tile set + tile map with planar/packed encodings.

use anyhow::Context;
use clap::Parser;
use gdt_retro::common::{emit, finish, load_png, save_png, write_bytes};
use gdt_retro::tiles::{run, sheet, Encoding, Options};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Convert a PNG into a deduplicated tile set + tile map (flip-aware) with N-bpp planar or packed encodings",
    long_about = "Cuts the image into 8xH tiles, builds a global palette (transparent = index 0), \
deduplicates tiles including H/V/HV mirrored copies and encodes them as planar-rows, \
planar-pairs or packed pixels. Map entries are u16 LE: bits 0-11 tile, bit 14 hflip, bit 15 vflip. \
The result is decoded again and compared with the input to prove it is lossless.\n\n\
Exit codes: 0 ok, 1 budget/colour constraint violated, 2 usage/IO/parse error."
)]
struct Cli {
    /// Input PNG.
    input: PathBuf,
    /// Bits per pixel (1..=8).
    #[arg(long, default_value_t = 2)]
    bpp: u32,
    /// Tile height in pixels (tile width is always 8).
    #[arg(long, default_value_t = 8)]
    tile_h: usize,
    /// planar-rows | planar-pairs | packed
    #[arg(long, default_value = "planar-rows")]
    encoding: String,
    /// Disable flip-aware deduplication.
    #[arg(long)]
    no_flip: bool,
    /// Maximum number of unique tiles allowed.
    #[arg(long)]
    max_tiles: Option<usize>,
    /// Write encoded tile data here.
    #[arg(long)]
    tiles_out: Option<PathBuf>,
    /// Write the tile map (u16 LE entries) here.
    #[arg(long)]
    map_out: Option<PathBuf>,
    /// Write a PNG sheet of the unique tiles here.
    #[arg(long)]
    sheet: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let img = load_png(&cli.input)?;
    let opt = Options {
        tile_h: cli.tile_h,
        bpp: cli.bpp,
        allow_flips: !cli.no_flip,
        encoding: Encoding::parse(&cli.encoding)?,
    };
    let (report, conv, tileset, map) = run(&img, &opt, cli.max_tiles).context("tile conversion")?;
    if let Some(p) = &cli.tiles_out {
        write_bytes(p, &tileset)?;
    }
    if let Some(p) = &cli.map_out {
        write_bytes(p, &map)?;
    }
    if let Some(p) = &cli.sheet {
        save_png(p, &sheet(&conv, cli.tile_h))?;
    }
    emit(cli.json, &report, || {
        let mut s = format!(
            "map {}x{} tiles ({}x{} px each), {} colours, {} bpp {:?}\n\
             tiles: {} total, {} unique ({} exact dups, {} flip dups)\n\
             bytes: tileset {}, map {}; round-trip {}\n",
            report.width_tiles,
            report.height_tiles,
            report.tile_size[0],
            report.tile_size[1],
            report.colors,
            report.bpp,
            report.encoding,
            report.total_tiles,
            report.unique_tiles,
            report.exact_duplicates,
            report.flip_duplicates,
            report.tileset_bytes,
            report.map_bytes,
            if report.roundtrip_ok { "ok" } else { "FAILED" }
        );
        for p in &report.problems {
            s.push_str(&format!("FAIL: {p}\n"));
        }
        if report.ok {
            s.push_str("OK\n");
        }
        s
    });
    Ok(report.ok)
}
