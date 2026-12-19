//! anim-blendspace: triangulate, lint and sample 1D/2D blend spaces.

use clap::Parser;
use gdt_animation::blendspace::{self, BlendSpace, Prepared};
use gdt_animation::common::{load_structured, parse_floats, to_json_pretty, write_text};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-blendspace",
    version,
    about = "Sample 1D/2D blend spaces (Delaunay + barycentric), detect holes, duplicates, degenerate and sliver triangles, bake weight grids"
)]
struct Cli {
    input: PathBuf,
    /// Grid resolution per axis for coverage checks and baking.
    #[arg(long, default_value_t = 17)]
    resolution: usize,
    /// Query weights at "x" or "x,y".
    #[arg(long)]
    at: Option<String>,
    /// Write the baked weight grid (JSON).
    #[arg(long)]
    grid_out: Option<PathBuf>,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let bs: BlendSpace = load_structured(&cli.input)?;
    let (rep, coverage, built) = blendspace::lint_prepared(&bs, cli.resolution)?;
    // Reuse the prepared space and grid the lint already built.
    let (prep, lint_grid) = match built {
        Some((p, g)) => (p, Some(g)),
        None => (Prepared::new(&bs)?, None),
    };
    let query = match &cli.at {
        Some(s) => {
            let v = parse_floats(s)?;
            anyhow::ensure!(
                v.len() == bs.axes.len(),
                "--at needs {} coordinate(s)",
                bs.axes.len()
            );
            Some(prep.sample(&v))
        }
        None => None,
    };
    if let Some(p) = &cli.grid_out {
        let grid = match lint_grid {
            Some(g) => g,
            None => prep.grid(cli.resolution),
        };
        write_text(
            p,
            &to_json_pretty(
                &serde_json::json!({"name": bs.name, "axes": bs.axes, "resolution": cli.resolution, "triangles": prep.tris, "grid": grid}),
            ),
        )?;
    }
    if cli.json {
        println!(
            "{}",
            to_json_pretty(
                &serde_json::json!({"coverage": coverage, "triangles": prep.tris.len(), "report": rep, "query": query})
            )
        );
    } else {
        println!(
            "blend space '{}': {}D, {} samples, {} triangles, coverage {:.1}% on {}^{} grid",
            bs.name,
            bs.axes.len(),
            bs.samples.len(),
            prep.tris.len(),
            coverage * 100.0,
            cli.resolution,
            bs.axes.len()
        );
        if let Some(q) = &query {
            println!(
                "  weights at {:?}{}:",
                q.at,
                if q.covered {
                    ""
                } else {
                    " (outside hull, clamped)"
                }
            );
            for (clip, w) in &q.weights {
                println!("    {clip:<16} {w:.4}");
            }
        }
        print!("{}", rep.render());
    }
    Ok(rep.exit_code(cli.strict))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-blendspace: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
