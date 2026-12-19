use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::{read_text, write_text};
use gdt_world::wfc::{render, solve, verify, Tileset};

/// Wave function collapse (simple tiled model) from a TOML tileset with adjacency rules.
/// Backtracks on contradictions and restarts; exits 1 if no solution was found.
#[derive(Parser, Debug)]
#[command(name = "world-wfc", version)]
struct Args {
    /// Tileset TOML ([[tile]] name/glyph/weight, [[rule]] a/b/dir).
    tileset: PathBuf,
    #[arg(long, default_value_t = 32)]
    width: usize,
    #[arg(long, default_value_t = 16)]
    height: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Number of full restarts before giving up.
    #[arg(long, default_value_t = 10)]
    attempts: usize,
    /// Backtrack budget per attempt.
    #[arg(long, default_value_t = 500)]
    backtracks: usize,
    /// Write ASCII output here (otherwise stdout).
    #[arg(long)]
    ascii: Option<PathBuf>,
    /// Write JSON (tile names + stats) here.
    #[arg(long = "out-json")]
    out_json: Option<PathBuf>,
    /// Print a JSON summary to stdout.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    anyhow::ensure!(a.width > 0 && a.height > 0, "width/height must be positive");
    let ts = Tileset::from_toml(&read_text(&a.tileset)?)?;
    match solve(&ts, a.width, a.height, a.seed, a.attempts, a.backtracks) {
        Ok(r) => {
            let text = render(&ts, &r);
            let valid = verify(&ts, &r.grid);
            if let Some(p) = &a.ascii {
                write_text(p, &text)?;
            }
            if let Some(p) = &a.out_json {
                write_text(p, &serde_json::to_string_pretty(&r)?)?;
            }
            if a.json {
                gdt_world::cli::print_json(&serde_json::json!({
                    "ok": valid, "stats": r.stats, "width": r.width, "height": r.height,
                }))?;
            } else {
                if a.ascii.is_none() {
                    print!("{text}");
                }
                println!(
                    "solved in {} attempt(s), {} backtracks, {} contradictions; rules verified: {valid}",
                    r.stats.attempts, r.stats.backtracks, r.stats.contradictions
                );
            }
            Ok(valid)
        }
        Err(stats) => {
            if a.json {
                gdt_world::cli::print_json(&serde_json::json!({ "ok": false, "stats": stats }))?;
            } else {
                println!(
                    "FAIL: no solution after {} attempt(s) ({} backtracks, {} contradictions)",
                    stats.attempts, stats.backtracks, stats.contradictions
                );
            }
            Ok(false)
        }
    }
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
