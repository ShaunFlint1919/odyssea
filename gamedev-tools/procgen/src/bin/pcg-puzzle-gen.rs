//! pcg-puzzle-gen: nonogram (picross) generator with a uniqueness-guaranteeing line solver.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{emit, exit_with, load_doc, write_file, Outcome};
use gdt_procgen::nonogram::{
    clues, count_solutions, difficulty, random_grid, repair, solve, Clues, FILLED,
};
use gdt_procgen::rng::Rng;
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate nonogram puzzles (random blobs, a PNG silhouette or a text grid)
/// that pure line logic solves — which proves the solution is unique — and
/// rate their difficulty. `solve` checks a clue file for a unique solution.
///
/// Exit codes: 0 ok, 1 puzzle not uniquely line-solvable (or no/multiple
/// solutions in `solve`), 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-puzzle-gen", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Generate a puzzle.
    Gen {
        #[arg(long, default_value_t = 15)]
        width: usize,
        #[arg(long, default_value_t = 15)]
        height: usize,
        #[arg(long, default_value_t = 0.55)]
        density: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Use a PNG silhouette (dark opaque pixels are filled).
        #[arg(long)]
        from_png: Option<PathBuf>,
        /// Use a text grid (`#` filled, `.` empty).
        #[arg(long)]
        from_text: Option<PathBuf>,
        /// Do not modify image/text input to make it solvable (fail instead).
        #[arg(long)]
        no_repair: bool,
        /// Maximum cell toggles while repairing.
        #[arg(long, default_value_t = 400)]
        max_fixes: usize,
        /// Write a PNG of the solution.
        #[arg(long)]
        png: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Solve a clue file (JSON with `rows` and `cols`) and verify uniqueness.
    Solve {
        clues: PathBuf,
        /// Branch-node budget for the uniqueness search.
        #[arg(long, default_value_t = 200_000)]
        budget: usize,
        #[arg(long)]
        json: bool,
    },
}

fn load_grid(
    png: &Option<PathBuf>,
    text: &Option<PathBuf>,
) -> Result<Option<(Vec<bool>, usize, usize)>> {
    if let Some(p) = png {
        let img = image::open(p)
            .with_context(|| format!("reading {}", p.display()))?
            .to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        anyhow::ensure!(
            w > 0 && h > 0 && w <= 128 && h <= 128,
            "image must be 1..=128 px per side"
        );
        let g = img
            .pixels()
            .map(|p| p[3] > 127 && (p[0] as u32 + p[1] as u32 + p[2] as u32) < 3 * 160)
            .collect();
        return Ok(Some((g, w, h)));
    }
    if let Some(p) = text {
        let t = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        let rows: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let w = rows.first().map(|r| r.len()).unwrap_or(0);
        anyhow::ensure!(
            w > 0 && rows.iter().all(|r| r.len() == w),
            "text grid rows must be non-empty and equal width"
        );
        let g = rows
            .iter()
            .flat_map(|r| r.bytes().map(|b| b == b'#'))
            .collect();
        return Ok(Some((g, w, rows.len())));
    }
    Ok(None)
}

fn fmt_clue(v: &[usize], sep: &str) -> String {
    if v.is_empty() {
        return "0".into();
    }
    v.iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(sep)
}

fn render(c: &Clues, g: &[bool], w: usize) -> String {
    let mut s = String::from("cols: ");
    s.push_str(
        &c.cols
            .iter()
            .map(|v| fmt_clue(v, "."))
            .collect::<Vec<_>>()
            .join(" "),
    );
    s.push('\n');
    for (y, r) in c.rows.iter().enumerate() {
        let line: String = (0..w)
            .map(|x| if g[y * w + x] { '#' } else { '.' })
            .collect();
        s.push_str(&format!("{line}  {}\n", fmt_clue(r, " ")));
    }
    s
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Gen {
            width,
            height,
            density,
            seed,
            from_png,
            from_text,
            no_repair,
            max_fixes,
            png,
            json,
            out,
        } => {
            let mut rng = Rng::new(seed);
            let (mut g, w, h, from_input) = match load_grid(&from_png, &from_text)? {
                Some((g, w, h)) => (g, w, h, true),
                None => {
                    anyhow::ensure!(
                        (2..=128).contains(&width) && (2..=128).contains(&height),
                        "size must be 2..=128"
                    );
                    (
                        random_grid(width, height, density, &mut rng),
                        width,
                        height,
                        false,
                    )
                }
            };
            let fixes = if from_input && no_repair {
                if solve(&clues(&g, w, h)).solved {
                    Some(0)
                } else {
                    None
                }
            } else {
                repair(&mut g, w, h, &mut rng, max_fixes)
            };
            let Some(fixes) = fixes else {
                eprintln!(
                    "pcg-puzzle-gen: puzzle is not uniquely line-solvable (repair {})",
                    if no_repair {
                        "disabled"
                    } else {
                        "budget exhausted"
                    }
                );
                return Ok(Outcome::Fail);
            };
            let c = clues(&g, w, h);
            let r = solve(&c);
            debug_assert!(r.solved && r.grid.iter().zip(&g).all(|(&v, &f)| (v == FILLED) == f));
            let (label, score) = difficulty(&r, w, h);
            if let Some(p) = &png {
                let scale = 8u32;
                let img = image::RgbaImage::from_fn(w as u32 * scale, h as u32 * scale, |x, y| {
                    let f = g[(y / scale) as usize * w + (x / scale) as usize];
                    let edge = x % scale == 0 || y % scale == 0;
                    if f {
                        image::Rgba([30, 30, 40, 255])
                    } else if edge {
                        image::Rgba([200, 200, 210, 255])
                    } else {
                        image::Rgba([245, 245, 240, 255])
                    }
                });
                let mut bytes = Vec::new();
                img.write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )?;
                write_file(p, &bytes)?;
            }
            let text = if json {
                let sol: Vec<String> = (0..h)
                    .map(|y| {
                        (0..w)
                            .map(|x| if g[y * w + x] { '#' } else { '.' })
                            .collect()
                    })
                    .collect();
                serde_json::to_string_pretty(&serde_json::json!({
                    "tool": "pcg-puzzle-gen", "seed": seed, "width": w, "height": h, "rows": c.rows, "cols": c.cols,
                    "solution": sol, "fixes": fixes, "difficulty": label, "score": score,
                    "sweeps": r.sweeps, "productive_lines": r.productive_lines,
                    "fill_ratio": g.iter().filter(|&&f| f).count() as f64 / (w * h) as f64
                }))? + "\n"
            } else {
                format!(
                    "{w}x{h} {label} (score {score}, {fixes} fixes)\n{}",
                    render(&c, &g, w)
                )
            };
            emit(out.as_deref(), &text)?;
            Ok(Outcome::Pass)
        }
        Cmd::Solve {
            clues: path,
            budget,
            json,
        } => {
            let mut c: Clues = load_doc(&path)?;
            for l in c.rows.iter_mut().chain(c.cols.iter_mut()) {
                l.retain(|&x| x > 0);
            }
            anyhow::ensure!(
                !c.rows.is_empty() && !c.cols.is_empty(),
                "clues need rows and cols"
            );
            let r = solve(&c);
            let count = if r.solved {
                Some(1)
            } else if r.contradiction {
                Some(0)
            } else {
                count_solutions(&c, 2, budget)
            };
            let status = match (r.solved, count) {
                (true, _) => "unique_line_solvable",
                (false, Some(0)) => "no_solution",
                (false, Some(1)) => "unique_needs_search",
                (false, Some(_)) => "multiple_solutions",
                (false, None) => "search_budget_exhausted",
            };
            let (label, score) = difficulty(&r, c.cols.len(), c.rows.len());
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "tool": "pcg-puzzle-gen", "status": status, "unknown_after_logic": r.unknown_cells,
                        "difficulty": label, "score": score, "sweeps": r.sweeps
                    }))?
                );
            } else {
                println!(
                    "{status} (unknown after line logic: {}, difficulty {label})",
                    r.unknown_cells
                );
            }
            Ok(Outcome::from_ok(matches!(
                status,
                "unique_line_solvable" | "unique_needs_search"
            )))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
