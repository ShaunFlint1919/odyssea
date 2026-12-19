//! vfx-flipbook: pack PNG frames into a sub-UV sheet with frame-blend
//! metadata, or validate a sheet against a flipbook definition.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_vfx::error::{load_toml, write_file};
use gdt_vfx::flipbook::{blend_table, pack, validate, FlipbookDef};
use gdt_vfx::img::{load_rgba, save_rgba};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-flipbook",
    version,
    about = "Flipbook / sub-UV sheet packer and validator"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Emit JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pack every PNG in a directory (sorted by name) into a sheet.
    Pack {
        #[arg(long)]
        frames_dir: PathBuf,
        /// Columns (default: ceil(sqrt(frames))).
        #[arg(long)]
        cols: Option<u32>,
        /// Edge-extruded gutter per frame side, px.
        #[arg(long, default_value_t = 1)]
        pad: u32,
        /// Playback rate for the blend table.
        #[arg(long, default_value_t = 30.0)]
        fps: f32,
        /// Blend-table sample rate (Hz).
        #[arg(long, default_value_t = 60.0)]
        sample_rate: f32,
        #[arg(long)]
        looping: bool,
        #[arg(long)]
        out: PathBuf,
        /// Metadata JSON (layout, UV rects, blend table).
        #[arg(long)]
        meta: Option<PathBuf>,
    },
    /// Validate a sheet against a flipbook definition (TOML).
    Validate {
        #[arg(long)]
        sheet: PathBuf,
        #[arg(long)]
        def: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_cli(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-flipbook: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    match cli.cmd {
        Cmd::Pack {
            frames_dir,
            cols,
            pad,
            fps,
            sample_rate,
            looping,
            out,
            meta,
        } => {
            anyhow::ensure!(
                fps > 0.0 && sample_rate > 0.0,
                "--fps and --sample-rate must be > 0"
            );
            let mut files: Vec<PathBuf> = std::fs::read_dir(&frames_dir)
                .with_context(|| format!("reading {}", frames_dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
                .collect();
            files.sort();
            anyhow::ensure!(
                !files.is_empty(),
                "no PNG frames in {}",
                frames_dir.display()
            );
            let frames = files
                .iter()
                .map(|f| load_rgba(f))
                .collect::<gdt_vfx::Result<Vec<_>>>()?;
            let cols = cols.unwrap_or_else(|| (frames.len() as f64).sqrt().ceil() as u32);
            let (sheet, layout) = pack(&frames, cols, pad)?;
            save_rgba(&out, layout.sheet_w, layout.sheet_h, sheet.as_raw())?;
            let uvs: Vec<[f32; 4]> = (0..layout.count).map(|i| layout.uv_rect(i)).collect();
            let table = blend_table(layout.count, fps, sample_rate, looping);
            let doc = serde_json::json!({
                "sheet": out, "layout": layout, "fps": fps, "looping": looping,
                "uv_rects": uvs, "blend": table,
            });
            if let Some(m) = &meta {
                write_file(m, serde_json::to_string_pretty(&doc)?.as_bytes())?;
            }
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "layout": layout, "blend_samples": table.len() })
                    )?
                );
            } else {
                println!(
                    "packed {} frames ({}x{}) into {}x{} sheet ({} cols x {} rows, pad {}) -> {}",
                    layout.count,
                    layout.frame_w,
                    layout.frame_h,
                    layout.sheet_w,
                    layout.sheet_h,
                    layout.cols,
                    layout.rows,
                    pad,
                    out.display()
                );
                println!(
                    "blend table: {} samples over {:.3}s cycle",
                    table.len(),
                    layout.count as f32 / fps
                );
            }
            Ok(gdt_vfx::EXIT_OK)
        }
        Cmd::Validate { sheet, def } => {
            let d: FlipbookDef = load_toml(&def)?;
            let img = load_rgba(&sheet)?;
            let (layout, issues) = validate(&img, &d);
            let pass = issues.iter().all(|i| !i.error);
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "layout": layout, "issues": issues, "pass": pass })
                    )?
                );
            } else {
                for i in &issues {
                    println!(
                        "{} {}",
                        if i.error { "error:  " } else { "warning:" },
                        i.message
                    );
                }
                println!(
                    "{} ({} issues)",
                    if pass { "PASS" } else { "FAIL" },
                    issues.len()
                );
            }
            Ok(if pass {
                gdt_vfx::EXIT_OK
            } else {
                gdt_vfx::EXIT_CHECK_FAILED
            })
        }
    }
}
