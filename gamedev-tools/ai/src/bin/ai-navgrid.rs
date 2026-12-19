//! ai-navgrid: bake clearance maps, find islands per agent radius, export region graphs.

use clap::Parser;
use gdt_ai::common::{cli, Grid};
use gdt_ai::navgrid::{
    clearance, islands, region_graph, render_clearance, render_islands, required_clearance,
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-navgrid",
    about = "Bake walkability/clearance for agent radii, detect islands and export a region graph"
)]
struct Args {
    /// Map file (ASCII, MovingAI .map or JSON).
    map: PathBuf,
    /// Agent radii in tiles (comma separated).
    #[arg(long, value_delimiter = ',', default_value = "0.4")]
    radii: Vec<f64>,
    /// Sector size for the region graph.
    #[arg(long, default_value_t = 8)]
    sector: usize,
    /// Use 4-connectivity for islands.
    #[arg(long)]
    four: bool,
    /// Fail if any radius has more islands than this.
    #[arg(long)]
    max_islands: Option<usize>,
    /// Fail if the listed marker letters (e.g. "SG") are not all on one island (smallest radius).
    #[arg(long)]
    connect_markers: Option<String>,
    /// Directory for baked artefacts (clearance.txt, islands_<r>.txt, regions_<r>.json).
    #[arg(long)]
    out_dir: Option<PathBuf>,
    /// Emit JSON summary.
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let grid = Grid::load(&a.map)?;
    let clear = clearance(&grid);
    let mut problems = Vec::new();
    let mut summary = Vec::new();
    if let Some(dir) = &a.out_dir {
        cli::emit(
            Some(&dir.join("clearance.txt")),
            &render_clearance(&grid, &clear),
        )?;
    }
    let mut radii = a.radii.clone();
    radii.sort_by(f64::total_cmp);
    for (ri, &r) in radii.iter().enumerate() {
        if r.is_nan() || r < 0.0 {
            anyhow::bail!("radius must be >= 0, got {r}");
        }
        let need = required_clearance(r);
        let (labels, sizes) = islands(&grid, &clear, need, !a.four);
        let rg = region_graph(&grid, &clear, need, a.sector, &labels);
        let walkable: usize = sizes.iter().sum();
        if let Some(max) = a.max_islands {
            if sizes.len() > max {
                problems.push(format!(
                    "radius {r}: {} islands (max {max}), sizes {:?}",
                    sizes.len(),
                    sizes
                ));
            }
        }
        if ri == 0 {
            if let Some(ms) = &a.connect_markers {
                let mut first: Option<(char, u32)> = None;
                for m in ms.chars() {
                    let Some((x, y)) = grid.marker(m) else {
                        anyhow::bail!("marker {m:?} not found in map");
                    };
                    let l = labels[grid.idx(x, y)];
                    if l == u32::MAX {
                        problems.push(format!(
                            "marker {m} at ({x},{y}) is not walkable for radius {r}"
                        ));
                        continue;
                    }
                    match first {
                        None => first = Some((m, l)),
                        Some((fm, fl)) if fl != l => problems.push(format!(
                            "marker {m} is on a different island than {fm} (radius {r})"
                        )),
                        _ => {}
                    }
                }
            }
        }
        if let Some(dir) = &a.out_dir {
            cli::emit(
                Some(&dir.join(format!("islands_r{r}.txt"))),
                &render_islands(&grid, &labels),
            )?;
            cli::emit(
                Some(&dir.join(format!("regions_r{r}.json"))),
                &serde_json::to_string_pretty(&rg)?,
            )?;
        }
        summary.push(serde_json::json!({
            "radius": r,
            "required_clearance": need,
            "walkable_cells": walkable,
            "islands": sizes.len(),
            "island_sizes": sizes,
            "regions": rg.regions.len(),
            "portals": rg.portals.len(),
        }));
    }
    let ok = problems.is_empty();
    if a.json {
        let v = serde_json::json!({
            "map": a.map.display().to_string(),
            "width": grid.width, "height": grid.height,
            "open_cells": grid.walkable_count(),
            "max_clearance": clear.iter().max().copied().unwrap_or(0),
            "radii": summary, "problems": problems, "ok": ok,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{} ({}x{}), {} open cells",
            a.map.display(),
            grid.width,
            grid.height,
            grid.walkable_count()
        );
        for s in &summary {
            println!(
                "  radius {:>4}: walkable {:6}  islands {:3}  regions {:4}  portals {:4}",
                s["radius"], s["walkable_cells"], s["islands"], s["regions"], s["portals"]
            );
        }
        for p in &problems {
            println!("  FAIL {p}");
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok.into())
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
