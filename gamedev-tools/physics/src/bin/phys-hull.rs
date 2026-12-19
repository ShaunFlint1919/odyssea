use anyhow::{Context, Result};
use clap::Parser;
use gdt_physics::common::{exit_with, load_obj, write_obj_body};
use gdt_physics::hull::{decompose, quickhull, DecompParams};
use std::path::PathBuf;

/// Convex hull (3D quickhull) with a vertex budget, plus approximate convex
/// decomposition by voxel splitting. Fails (exit 1) when the hull error or the
/// part count exceeds the given limits.
#[derive(Parser)]
#[command(name = "phys-hull", version)]
struct Cli {
    /// Input mesh (Wavefront OBJ)
    input: PathBuf,
    /// Maximum hull vertex count
    #[arg(long, default_value_t = 64)]
    max_verts: usize,
    /// Maximum allowed hull error, relative to the bounding-box diagonal
    #[arg(long, default_value_t = 0.02)]
    max_error: f64,
    /// Write the hull (or decomposition parts) as OBJ
    #[arg(long)]
    out: Option<PathBuf>,
    /// Run approximate convex decomposition
    #[arg(long)]
    decompose: bool,
    /// Voxel resolution along the longest axis (decomposition)
    #[arg(long, default_value_t = 16)]
    voxels: usize,
    /// Minimum voxel/hull fill ratio before a part is accepted
    #[arg(long, default_value_t = 0.92)]
    min_fill: f64,
    /// Maximum recursion depth of the voxel splitter
    #[arg(long, default_value_t = 5)]
    max_depth: usize,
    /// Fail if decomposition yields more parts than this
    #[arg(long, default_value_t = 16)]
    max_parts: usize,
    /// Emit a JSON report
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let mesh = load_obj(&cli.input)?;
    let (lo, hi) = mesh.bounds();
    let diag = (hi - lo).len();
    let hull = quickhull(&mesh.verts, cli.max_verts).context("computing hull")?;
    let rel_err = hull.max_outside / diag.max(1e-12);
    let mesh_vol = mesh.signed_volume();
    let hull_vol = hull.mesh.signed_volume();
    let mut ok = rel_err <= cli.max_error;
    let mut obj = String::new();
    let mut parts_json = Vec::new();
    let mut part_count = 0;
    if cli.decompose {
        let parts = decompose(
            &mesh,
            DecompParams {
                resolution: cli.voxels,
                min_fill: cli.min_fill,
                max_depth: cli.max_depth,
                max_hull_verts: cli.max_verts,
            },
        )?;
        part_count = parts.len();
        ok &= part_count <= cli.max_parts;
        let mut base = 0;
        for (i, p) in parts.iter().enumerate() {
            obj.push_str(&format!("o part_{i}\n"));
            write_obj_body(&mut obj, &p.hull, base);
            base += p.hull.verts.len();
            parts_json.push(serde_json::json!({
                "index": i, "verts": p.hull.verts.len(), "voxels": p.voxels,
                "fill": p.fill, "volume": p.hull.signed_volume(),
            }));
        }
    } else {
        obj = hull.mesh.to_obj("hull");
    }
    if let Some(out) = &cli.out {
        std::fs::write(out, &obj).with_context(|| format!("writing {}", out.display()))?;
    }
    if cli.json {
        let report = serde_json::json!({
            "input": cli.input.display().to_string(),
            "input_verts": mesh.verts.len(), "input_tris": mesh.tris.len(),
            "mesh_volume": mesh_vol, "open_edges": mesh.open_edges(),
            "hull_verts": hull.mesh.verts.len(), "hull_tris": hull.mesh.tris.len(),
            "hull_volume": hull_vol, "hull_error": hull.max_outside,
            "hull_error_relative": rel_err, "max_error": cli.max_error,
            "parts": parts_json, "ok": ok,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "mesh: {} verts, {} tris, volume {:.5}, open edges {}",
            mesh.verts.len(),
            mesh.tris.len(),
            mesh_vol,
            mesh.open_edges()
        );
        println!(
            "hull: {} verts, {} tris, volume {:.5} (convexity {:.3})",
            hull.mesh.verts.len(),
            hull.mesh.tris.len(),
            hull_vol,
            if hull_vol > 0.0 {
                mesh_vol / hull_vol
            } else {
                0.0
            }
        );
        println!(
            "hull error: {:.5} ({:.3}% of diagonal, limit {:.3}%)",
            hull.max_outside,
            rel_err * 100.0,
            cli.max_error * 100.0
        );
        if cli.decompose {
            println!(
                "decomposition: {part_count} parts (limit {})",
                cli.max_parts
            );
            for p in &parts_json {
                println!(
                    "  part {}: {} verts, {} voxels, fill {:.3}",
                    p["index"], p["verts"], p["voxels"], p["fill"]
                );
            }
        }
        println!("{}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
