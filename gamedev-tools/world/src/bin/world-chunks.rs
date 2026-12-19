use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::chunks::{plan, synthesize, WorldSpec};
use gdt_world::common::{parse_json, read_text, write_text};

/// World-partition streaming planner: evaluates candidate cell sizes, derives load radii
/// from the view distance and checks per-cell and resident memory/object budgets.
/// Exits 1 if no candidate cell size fits the budget.
#[derive(Parser, Debug)]
#[command(name = "world-chunks", version)]
struct Args {
    /// World spec JSON (bounds, view_distance, budget, candidate_cells, objects).
    spec: PathBuf,
    /// Replace the object list with N synthesized clustered objects.
    #[arg(long)]
    synthesize: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the spec actually used (e.g. with synthesized objects) here.
    #[arg(long)]
    dump_spec: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let mut spec: WorldSpec = parse_json(&read_text(&a.spec)?)?;
    if let Some(n) = a.synthesize {
        spec.objects = synthesize(spec.bounds, n, a.seed);
    }
    if let Some(p) = &a.dump_spec {
        write_text(p, &serde_json::to_string_pretty(&spec)?)?;
    }
    let p = plan(&spec)?;
    let ok = p.chosen.is_some();
    if a.json {
        gdt_world::cli::print_json(
            &serde_json::json!({ "ok": ok, "objects": spec.objects.len(), "plan": p }),
        )?;
    } else {
        println!(
            "{} objects, view distance {}",
            spec.objects.len(),
            spec.view_distance
        );
        println!(
            "{:>7} {:>9} {:>6} {:>7} {:>9} {:>8} {:>9} {:>9}  status",
            "cell", "grid", "radius", "loaded", "cellMB", "objs", "peakMB", "streamMB"
        );
        for c in &p.candidates {
            let mark = if Some(c.cell_size) == p.chosen {
                " <= chosen"
            } else {
                ""
            };
            println!(
                "{:>7} {:>9} {:>6} {:>7} {:>9.2} {:>8} {:>9.2} {:>9.2}  {}{}",
                c.cell_size,
                format!("{}x{}", c.grid[0], c.grid[1]),
                c.load_radius_cells,
                c.cells_loaded_max,
                c.max_cell_memory_mb,
                c.max_cell_objects,
                c.peak_resident_mb,
                c.worst_stream_in_mb,
                if c.valid {
                    "ok".to_string()
                } else {
                    c.violations.join("; ")
                },
                mark
            );
        }
        if !ok {
            println!("FAIL: no candidate cell size satisfies the budget");
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
