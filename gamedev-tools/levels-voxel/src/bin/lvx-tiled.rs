use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::common::{
    format_issues, read_text, to_json, write_bytes, write_text, Severity,
};
use gdt_levels_voxel::tiled;

/// Validate a Tiled JSON map (.tmj) and export a normalized engine-friendly JSON and/or
/// binary form. Handles CSV and base64 (zlib/gzip) layer data, infinite-map chunks,
/// group layers, object layers and tileset firstgid ranges with flip flags.
/// Exit codes: 0 valid, 1 validation errors, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-tiled", version)]
struct Args {
    /// Tiled map in JSON format.
    map: PathBuf,
    /// Write the normalized JSON export here.
    #[arg(long)]
    export: Option<PathBuf>,
    /// Write the compact binary export (LVXT) here.
    #[arg(long)]
    binary: Option<PathBuf>,
    /// Treat warnings as errors.
    #[arg(long)]
    strict: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let map = tiled::parse(&read_text(&a.map)?)?;
    let an = tiled::analyze(&map);
    let ok = an.ok && !(a.strict && an.issues.iter().any(|i| i.severity == Severity::Warning));
    if let Some(p) = &a.export {
        write_text(p, &to_json(&an.export))?;
    }
    if let Some(p) = &a.binary {
        write_bytes(p, &tiled::export_binary(&an.export))?;
    }
    if a.json {
        print!("{}", to_json(&an));
    } else {
        let s = &an.stats;
        println!(
            "{}: {}x{} tiles, {} tile layers ({} cells, {} flipped), {} object layers ({} objects)",
            a.map.display(),
            map.width,
            map.height,
            s.tile_layers,
            s.filled_cells,
            s.flipped_cells,
            s.object_layers,
            s.objects
        );
        print!("{}", format_issues(&an.issues));
        println!("{}", if ok { "OK" } else { "FAILED" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-tiled: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
