//! Check / fix per-tile colour limits and shared sub-palette assignment.

use clap::Parser;
use gdt_retro::common::{emit, finish, load_png, save_png, write_text};
use gdt_retro::palette_fit::{fix, parse_backdrop, solve, Options};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Assign tiles to K shared sub-palettes of C colours (greedy + seeded refinement) and report or fix violations",
    long_about = "Each tile's colours (plus an optional shared backdrop colour) must fit one of K sub-palettes \
of at most C colours. The assignment is found greedily and refined by seeded local search. \
--fix writes a corrected PNG where overflowing sub-palettes are trimmed to their most-used colours \
and pixels are remapped to the nearest kept colour.\n\n\
Exit codes: 0 input satisfies the constraints, 1 violations found, 2 usage/IO/parse error."
)]
struct Cli {
    input: PathBuf,
    #[arg(long, default_value_t = 8)]
    tile_w: usize,
    #[arg(long, default_value_t = 8)]
    tile_h: usize,
    /// Number of sub-palettes available.
    #[arg(long, default_value_t = 4)]
    subpalettes: usize,
    /// Colours per sub-palette, including the shared backdrop slot.
    #[arg(long, default_value_t = 4)]
    colors: usize,
    /// Shared backdrop colour: auto (transparent or most frequent), none, or #rrggbb.
    #[arg(long, default_value = "auto")]
    backdrop: String,
    /// Local-search iterations after the greedy pass.
    #[arg(long, default_value_t = 20000)]
    iterations: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write a corrected PNG.
    #[arg(long)]
    fix: Option<PathBuf>,
    /// Write the full report (with assignment grid) as JSON here.
    #[arg(long)]
    report: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let img = load_png(&cli.input)?;
    let o = Options {
        tile_w: cli.tile_w,
        tile_h: cli.tile_h,
        subpalettes: cli.subpalettes,
        colors_per_sub: cli.colors,
        backdrop: parse_backdrop(&cli.backdrop, &img)?,
        iterations: cli.iterations,
        seed: cli.seed,
    };
    let sol = solve(&img, &o)?;
    if let Some(p) = &cli.fix {
        save_png(p, &fix(&img, &o, &sol))?;
    }
    if let Some(p) = &cli.report {
        write_text(p, &serde_json::to_string_pretty(&sol.report)?)?;
    }
    let r = &sol.report;
    emit(cli.json, r, || {
        let mut s = format!(
            "{}x{} tiles, {} unique colour sets, backdrop {}\ncost: greedy {} -> refined {}\n",
            r.tiles[0],
            r.tiles[1],
            r.unique_color_sets,
            r.backdrop.as_deref().unwrap_or("none"),
            r.greedy_cost,
            r.refined_cost
        );
        for (i, p) in r.subpalettes.iter().enumerate() {
            s.push_str(&format!("  sub-palette {i}: {}\n", p.join(" ")));
        }
        for v in &r.violations {
            s.push_str(&format!(
                "FAIL tile ({},{}): {}\n",
                v.tile_x, v.tile_y, v.reason
            ));
        }
        if r.violation_count > r.violations.len() {
            s.push_str(&format!("... {} violations total\n", r.violation_count));
        }
        if r.ok {
            s.push_str("OK\n");
        }
        s
    });
    Ok(r.ok)
}
