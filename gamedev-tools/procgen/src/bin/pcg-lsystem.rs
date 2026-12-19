//! pcg-lsystem: stochastic L-system expansion + 3D turtle → SVG / OBJ.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_procgen::cli::{exit_with, load_doc, write_file, Outcome};
use gdt_procgen::lsystem::{bounds, expand, interpret, preset, to_obj, to_svg, validate, LSystem};
use gdt_procgen::rng::Rng;
use std::path::PathBuf;
use std::process::ExitCode;

/// Expand an L-system (preset or TOML/JSON file) and draw it with a turtle.
///
/// Turtle: F/G draw (configurable), f move, + - yaw, & ^ pitch, \ / roll,
/// | turn around, ! shrink step, [ ] push/pop.
///
/// Exit codes: 0 ok, 1 invalid definition or expansion exceeded --max-len, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-lsystem", version)]
struct Args {
    /// Preset: koch | dragon | sierpinski | plant | bush | tree3d.
    #[arg(long, default_value = "plant")]
    preset: String,
    /// Definition file (TOML or JSON); overrides --preset.
    #[arg(long)]
    file: Option<PathBuf>,
    #[arg(long)]
    iterations: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Maximum expanded string length.
    #[arg(long, default_value_t = 4_000_000)]
    max_len: usize,
    /// Only validate the definition.
    #[arg(long)]
    check: bool,
    #[arg(long)]
    svg: Option<PathBuf>,
    #[arg(long)]
    obj: Option<PathBuf>,
    #[arg(long, default_value_t = 800.0)]
    size: f64,
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> Result<Outcome> {
    let mut l: LSystem = match &a.file {
        Some(p) => load_doc(p).with_context(|| format!("loading {}", p.display()))?,
        None => preset(&a.preset)?,
    };
    if let Some(i) = a.iterations {
        l.iterations = i;
    }
    let problems = validate(&l);
    if a.check || !problems.is_empty() {
        if a.json {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"tool": "pcg-lsystem", "ok": problems.is_empty(), "problems": problems})
                )?
            );
        } else {
            for p in &problems {
                println!("problem: {p}");
            }
            println!("{}", if problems.is_empty() { "OK" } else { "FAIL" });
        }
        return Ok(Outcome::from_ok(problems.is_empty()));
    }
    let mut rng = Rng::new(a.seed);
    let sym = match expand(&l, &mut rng, a.max_len) {
        Ok(s) => s,
        Err(gdt_procgen::Error::Constraint(m)) => {
            eprintln!("pcg-lsystem: {m}");
            return Ok(Outcome::Fail);
        }
        Err(e) => return Err(e.into()),
    };
    let segs = interpret(&l, &sym, &mut rng);
    if let Some(p) = &a.svg {
        write_file(p, to_svg(&segs, a.size).as_bytes())?;
    }
    if let Some(p) = &a.obj {
        write_file(p, to_obj(&segs).as_bytes())?;
    }
    let (mn, mx) = bounds(&segs);
    let depth = segs.iter().map(|s| s.depth).max().unwrap_or(0);
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "tool": "pcg-lsystem", "seed": a.seed, "iterations": l.iterations, "symbols": sym.len(),
                "segments": segs.len(), "max_depth": depth, "bounds_min": mn, "bounds_max": mx,
                "svg": a.svg, "obj": a.obj
            }))?
        );
    } else {
        println!(
            "{} symbols, {} segments, depth {depth}, extent {:.1} x {:.1} x {:.1}",
            sym.len(),
            segs.len(),
            mx[0] - mn[0],
            mx[1] - mn[1],
            mx[2] - mn[2]
        );
    }
    Ok(Outcome::Pass)
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
