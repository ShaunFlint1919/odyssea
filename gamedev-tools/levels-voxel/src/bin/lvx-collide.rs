use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::collide::{self, ClassMap};
use gdt_levels_voxel::common::{format_issues, read_text, to_json, write_text, Grid};

/// Tile collision → merged collision geometry: greedy rectangles and marching-squares
/// contour polygons for solid tiles, merged slope surfaces and tagged one-way platforms.
/// Checks unsupported slopes, blocked one-way platforms and a shape budget.
/// Exit codes: 0 ok, 1 check failures, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-collide", version)]
struct Args {
    /// .txt ASCII grid (# solid, / and \ slopes, = one-way, . empty) or level JSON.
    grid: PathBuf,
    /// Grid layer name for level JSON inputs.
    #[arg(long)]
    layer: Option<String>,
    /// Tile size in pixels for output coordinates.
    #[arg(long, default_value_t = 16)]
    tile_size: u32,
    /// Solid cell values (JSON inputs; default: every non-zero value not in another class).
    #[arg(long, value_delimiter = ',')]
    solid: Vec<u32>,
    /// Cell values for slopes rising to the right.
    #[arg(long, value_delimiter = ',')]
    slope_r: Vec<u32>,
    /// Cell values for slopes rising to the left.
    #[arg(long, value_delimiter = ',')]
    slope_l: Vec<u32>,
    /// Cell values for one-way platforms.
    #[arg(long, value_delimiter = ',')]
    oneway: Vec<u32>,
    /// Fail if rectangles + segments exceed this.
    #[arg(long)]
    max_shapes: Option<usize>,
    /// Write the collision JSON here.
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Print the full report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let (grid, classes): (Grid, ClassMap) = if a.grid.extension().is_some_and(|e| e == "txt") {
        let (legend, cm) = ClassMap::ascii();
        (Grid::from_ascii(&read_text(&a.grid)?, &legend)?, cm)
    } else {
        let g = gdt_levels_voxel::autotile::load_grid(&a.grid, a.layer.as_deref())?;
        let mut cm = ClassMap {
            solid: a.solid.clone(),
            slope_r: a.slope_r.clone(),
            slope_l: a.slope_l.clone(),
            one_way: a.oneway.clone(),
        };
        if cm.solid.is_empty() {
            let mut vals: Vec<u32> = g.cells.iter().copied().filter(|&v| v != 0).collect();
            vals.sort_unstable();
            vals.dedup();
            cm.solid = vals
                .into_iter()
                .filter(|v| {
                    !cm.slope_r.contains(v) && !cm.slope_l.contains(v) && !cm.one_way.contains(v)
                })
                .collect();
        }
        (g, cm)
    };
    let c = collide::build(&grid, &classes, a.tile_size, a.max_shapes);
    if let Some(p) = &a.out {
        write_text(p, &to_json(&c))?;
    }
    if a.json {
        print!("{}", to_json(&c));
    } else {
        let s = &c.stats;
        println!(
            "{}x{}: {} solid cells -> {} rects ({:.1}x fewer), {} polygons / {} vertices, {} segments",
            grid.width, grid.height, s.solid_cells, s.merged_rects,
            s.naive_boxes as f64 / s.merged_rects.max(1) as f64, s.polygons, s.polygon_vertices, s.segments
        );
        print!("{}", format_issues(&c.issues));
        println!("{}", if c.ok { "OK" } else { "FAILED" });
    }
    Ok(c.ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-collide: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
