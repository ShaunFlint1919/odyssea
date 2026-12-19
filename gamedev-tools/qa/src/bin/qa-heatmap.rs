use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::heatmap::{self, Bounds};
use std::path::PathBuf;
use std::process::ExitCode;

/// Playtest position logs -> coverage heatmap PNG, unvisited regions, death clusters.
#[derive(Parser)]
#[command(name = "qa-heatmap", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyze a CSV log (session,t,x,y,event). Exit 1 on low coverage or a large death cluster.
    Analyze {
        input: PathBuf,
        /// Map bounds: minx,miny,maxx,maxy
        #[arg(long, allow_hyphen_values = true)]
        bounds: String,
        /// Grid cell size in world units.
        #[arg(long, default_value_t = 10.0)]
        cell: f64,
        /// DBSCAN neighborhood radius for deaths (world units).
        #[arg(long, default_value_t = 5.0)]
        eps: f64,
        /// DBSCAN minimum neighbors for a core point.
        #[arg(long, default_value_t = 4)]
        min_pts: usize,
        /// Minimum cells for an unvisited region to be reported.
        #[arg(long, default_value_t = 4)]
        min_region: usize,
        /// Fail if coverage % is below this.
        #[arg(long, default_value_t = 60.0)]
        min_coverage: f64,
        /// Fail if any death cluster has more deaths than this.
        #[arg(long, default_value_t = 10)]
        max_death_cluster: usize,
        /// Output PNG path.
        #[arg(long)]
        png: Option<PathBuf>,
        /// Pixels per cell in the PNG.
        #[arg(long, default_value_t = 8)]
        scale: u32,
        #[arg(long)]
        json: bool,
    },
    /// Generate a synthetic playtest log.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, allow_hyphen_values = true, default_value = "0,0,200,100")]
        bounds: String,
        #[arg(long, default_value_t = 20)]
        sessions: usize,
        #[arg(long, default_value_t = 500)]
        steps: usize,
        /// Fraction of map width players explore.
        #[arg(long, default_value_t = 1.0)]
        explore: f64,
        /// Number of deaths placed at a single trap.
        #[arg(long, default_value_t = 0)]
        trap_deaths: usize,
        #[arg(long)]
        out: PathBuf,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            bounds,
            sessions,
            steps,
            explore,
            trap_deaths,
            out,
        } => {
            let b = Bounds::parse(&bounds)?;
            write_text(
                &out,
                &heatmap::synth(
                    seed,
                    b,
                    sessions,
                    steps,
                    explore.clamp(0.01, 1.0),
                    trap_deaths,
                ),
            )?;
            println!("wrote {}", out.display());
            Ok(true)
        }
        Cmd::Analyze {
            input,
            bounds,
            cell,
            eps,
            min_pts,
            min_region,
            min_coverage,
            max_death_cluster,
            png,
            scale,
            json,
        } => {
            if cell <= 0.0 || eps <= 0.0 || scale == 0 {
                anyhow::bail!("--cell, --eps and --scale must be positive");
            }
            let b = Bounds::parse(&bounds)?;
            let pts = heatmap::parse_csv(&read_text(&input)?)?;
            let r = heatmap::analyze(&pts, b, cell, eps, min_pts, min_region);
            if let Some(p) = &png {
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).ok();
                }
                heatmap::render(&r, b, cell, scale)
                    .save(p)
                    .with_context(|| format!("writing {}", p.display()))?;
            }
            let mut fails = Vec::new();
            if r.coverage_pct < min_coverage {
                fails.push(format!("coverage {:.1}% < {min_coverage}%", r.coverage_pct));
            }
            if let Some(c) = r.death_clusters.iter().find(|c| c.size > max_death_cluster) {
                fails.push(format!(
                    "death cluster of {} at ({:.1},{:.1}) > {max_death_cluster}",
                    c.size, c.center[0], c.center[1]
                ));
            }
            if json {
                let v = serde_json::json!({"report": r, "failures": fails});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "grid {}x{}, {} positions, {} deaths, coverage {:.1}%",
                    r.grid_w, r.grid_h, r.positions, r.deaths, r.coverage_pct
                );
                for reg in r.unvisited_regions.iter().take(5) {
                    println!(
                        "  unvisited region: {} cells, bbox [{:.0},{:.0} - {:.0},{:.0}]",
                        reg.cells, reg.bbox[0], reg.bbox[1], reg.bbox[2], reg.bbox[3]
                    );
                }
                for c in r.death_clusters.iter().take(5) {
                    println!(
                        "  death cluster: {} deaths at ({:.1},{:.1}) r={:.1}",
                        c.size, c.center[0], c.center[1], c.radius
                    );
                }
                for f in &fails {
                    println!("FAIL: {f}");
                }
                if fails.is_empty() {
                    println!("PASS");
                }
            }
            Ok(fails.is_empty())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
