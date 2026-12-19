//! Sprite sheet -> hardware sprite layout, and scene scanline/flicker analysis.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_retro::common::{emit, finish, load_png, parse_toml, read_text, write_text};
use gdt_retro::sprites::{analyse_scene, layout, Hardware, Scene};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Split sprite frames into hardware sprites and check per-scanline limits with a flicker plan",
    long_about = "layout: cut each frame of a sheet into WxH hardware sprites using an optimal per-band \
interval cover (and the best band offset), deduplicating mirrored pieces.\n\
scene: place frames per a TOML scene, count sprites per scanline, and when a line overflows \
search a rotation-based flicker plan (cycle length + step) that maximises the worst object's visibility.\n\n\
Exit codes: 0 ok, 1 scanline/sprite-table limits violated (or flicker cannot show every object), 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build metasprite tables for every frame of a sheet.
    Layout {
        sheet: PathBuf,
        #[arg(long)]
        frame_w: usize,
        #[arg(long)]
        frame_h: usize,
        #[arg(long, default_value_t = 8)]
        sprite_w: usize,
        #[arg(long, default_value_t = 8)]
        sprite_h: usize,
        /// Fail if any frame needs more hardware sprites than this.
        #[arg(long)]
        max_per_frame: Option<usize>,
        /// Write the metasprite table JSON here.
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Simulate a scene: per-scanline counts and flicker plan.
    Scene {
        scene: PathBuf,
        /// Accept overflow if a flicker plan shows every object.
        #[arg(long)]
        allow_flicker: bool,
        /// Longest flicker cycle (frames) to consider.
        #[arg(long, default_value_t = 4)]
        max_cycle: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Layout {
            sheet,
            frame_w,
            frame_h,
            sprite_w,
            sprite_h,
            max_per_frame,
            output,
            json,
        } => {
            let img = load_png(&sheet)?;
            let hw = Hardware {
                sprite_w,
                sprite_h,
                max_per_line: 8,
                max_total: 64,
                screen_h: 240,
            };
            let l = layout(&img, frame_w, frame_h, &hw)?;
            if let Some(o) = &output {
                write_text(o, &serde_json::to_string_pretty(&l)?)?;
            }
            let worst = l.frames.iter().map(|f| f.sprites).max().unwrap_or(0);
            let ok = max_per_frame.is_none_or(|m| worst <= m);
            emit(json, &l, || {
                let mut s = String::new();
                for f in &l.frames {
                    s.push_str(&format!(
                        "frame {:>2}: {:>2} sprites (naive grid {:>2}, band offset {})\n",
                        f.frame, f.sprites, f.naive_grid_sprites, f.band_offset
                    ));
                }
                s.push_str(&format!(
                    "{} sprites total, {} unique tiles\n",
                    l.total_sprites, l.unique_tiles
                ));
                if let Some(m) = max_per_frame {
                    s.push_str(&if ok {
                        "OK\n".into()
                    } else {
                        format!("FAIL: a frame needs {worst} sprites (max {m})\n")
                    });
                }
                s
            });
            Ok(ok)
        }
        Cmd::Scene {
            scene,
            allow_flicker,
            max_cycle,
            seed,
            json,
        } => {
            let sc: Scene = parse_toml(&scene.display().to_string(), &read_text(&scene)?)?;
            let sheet_path = scene
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join(&sc.sheet);
            let img = load_png(&sheet_path)
                .with_context(|| format!("loading sheet for {}", scene.display()))?;
            let l = layout(&img, sc.frame_w, sc.frame_h, &sc.hardware)?;
            let r = analyse_scene(&sc, &l, allow_flicker, max_cycle, seed)?;
            emit(json, &r, || {
                let mut s = format!(
                    "{} objects -> {} hardware sprites (table {}), peak {} per line (limit {})\n",
                    r.objects, r.hardware_sprites, r.max_total, r.peak_line_count, r.max_per_line
                );
                if let (Some(a), Some(b)) = (r.overflow_lines.first(), r.overflow_lines.last()) {
                    s.push_str(&format!(
                        "overflow on {} lines ({}..={}), worst {}\n",
                        r.overflow_lines.len(),
                        a.0,
                        b.0,
                        r.peak_line_count
                    ));
                }
                if let Some(f) = &r.flicker {
                    s.push_str(&format!(
                        "flicker plan: {} frame cycle, rotate by {} objects/frame, worst visibility {:.0}%\n",
                        f.cycle_frames,
                        f.rotation_step,
                        f.min_visibility * 100.0
                    ));
                    for (n, v) in &f.visibility {
                        s.push_str(&format!("  {n:<12} {:>4.0}%\n", v * 100.0));
                    }
                }
                for p in &r.problems {
                    s.push_str(&format!("FAIL: {p}\n"));
                }
                if r.ok {
                    s.push_str("OK\n");
                }
                s
            });
            Ok(r.ok)
        }
    }
}
