use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::common::{bench_best, to_json, write_text, Chunk};
use gdt_levels_voxel::vox_mesh;

/// Voxel chunk → greedy mesh with per-vertex ambient occlusion, written as OBJ with vertex
/// colours. Reports naive face count vs merged quads and optional timing.
#[derive(Parser, Debug)]
#[command(name = "lvx-vox-mesh", version)]
struct Args {
    /// LVXC chunk file.
    chunk: PathBuf,
    /// Write the greedy mesh OBJ here.
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Write the naive (one quad per face) OBJ here.
    #[arg(long)]
    naive_out: Option<PathBuf>,
    /// Time meshing over at least this many runs (0 = no timing, deterministic output).
    #[arg(long, default_value_t = 0)]
    bench: usize,
    /// Use the reference (unoptimized) mesher.
    #[arg(long)]
    reference: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let c = Chunk::load(&a.chunk)?;
    let f = if a.reference {
        vox_mesh::mesh_reference
    } else {
        vox_mesh::mesh
    };
    let m = f(&c);
    let name = a
        .chunk
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("chunk");
    if let Some(p) = &a.out {
        write_text(p, &vox_mesh::to_obj(&m, name))?;
    }
    if let Some(p) = &a.naive_out {
        write_text(p, &vox_mesh::to_obj(&vox_mesh::naive(&c), name))?;
    }
    let ms = (a.bench > 0).then(|| {
        (bench_best(a.bench, 0.2, || drop(std::hint::black_box(f(&c)))) * 1e6).round() / 1e3
    });
    let st = m.stats();
    if a.json {
        print!(
            "{}",
            to_json(
                &serde_json::json!({"chunk": [c.sx, c.sy, c.sz], "impl": if a.reference { "reference" } else { "fast" },
                "stats": st, "mesh_ms": ms})
            )
        );
    } else {
        println!(
            "{}x{}x{}: {} visible faces -> {} quads ({:.1}% fewer), {} triangles",
            c.sx,
            c.sy,
            c.sz,
            st.visible_faces,
            st.quads,
            st.reduction * 100.0,
            st.triangles
        );
        if let Some(ms) = ms {
            println!(
                "mesh time: {ms:.3} ms ({})",
                if a.reference { "reference" } else { "fast" }
            );
        }
    }
    Ok(true)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-vox-mesh: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
