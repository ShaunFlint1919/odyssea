//! Build meshlets (clusters) with bounds and normal cones.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json, write_bytes};
use gdt_assets3d::gltf::Gltf;
use gdt_assets3d::meshlet::{build, stats, verify, Limits, MeshletStats};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Meshlet builder: vertex/triangle-limited clusters with bounding spheres and normal cones",
    long_about = "Greedy adjacency-driven clustering (fewest new vertices, then compactness and normal \
coherence weighted by --cone-weight), Ritter bounding spheres, normal cones for cluster back-face \
culling; verifies coverage and limits; -o writes all meshlets as JSON.\n\n\
Exit codes: 0 ok, 1 triangle fill below --min-fill or verification failed, 2 usage/IO/parse error."
)]
struct Cli {
    file: PathBuf,
    #[arg(long, default_value_t = 64)]
    max_vertices: usize,
    #[arg(long, default_value_t = 124)]
    max_triangles: usize,
    #[arg(long, default_value_t = 0.25)]
    cone_weight: f32,
    /// Fail when average triangles/meshlet ÷ max_triangles is below this.
    #[arg(long)]
    min_fill: Option<f64>,
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct PrimReport {
    mesh: usize,
    primitive: usize,
    stats: MeshletStats,
    errors: Vec<String>,
    pass: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let g = Gltf::load(&cli.file).with_context(|| format!("loading {}", cli.file.display()))?;
    let lim = Limits {
        max_vertices: cli.max_vertices.clamp(3, 255),
        max_triangles: cli.max_triangles.clamp(1, 512),
        cone_weight: cli.cone_weight,
    };
    let mut reports = Vec::new();
    let mut all = Vec::new();
    for (m, p) in g.primitives() {
        let t = g.tri_mesh(m, p)?;
        let ms = build(&t.positions, &t.indices, lim);
        let errors = verify(&t.positions, &t.indices, &ms, lim);
        let st = stats(&ms, t.positions.len(), lim);
        let pass = errors.is_empty() && cli.min_fill.is_none_or(|f| st.triangle_fill >= f);
        reports.push(PrimReport {
            mesh: m,
            primitive: p,
            stats: st,
            errors,
            pass,
        });
        all.push(serde_json::json!({"mesh": m, "primitive": p, "meshlets": ms}));
    }
    if let Some(o) = &cli.output {
        write_bytes(o, serde_json::to_string(&all)?.as_bytes())?;
    }
    let ok = reports.iter().all(|r| r.pass);
    if cli.json {
        print_json(&reports);
    } else {
        println!(
            "{} (max {} verts / {} tris)",
            cli.file.display(),
            lim.max_vertices,
            lim.max_triangles
        );
        for r in &reports {
            let s = &r.stats;
            println!(
                "  mesh {} prim {}: {} meshlets  avg {:.1} verts {:.1} tris  fill {:.1}%  dup {:.2}x  cullable cones {:.0}%{}",
                r.mesh, r.primitive, s.meshlets, s.avg_vertices, s.avg_triangles, s.triangle_fill * 100.0,
                s.vertex_duplication, s.cullable_cones * 100.0, if r.pass { "" } else { "  FAIL" }
            );
            for e in &r.errors {
                println!("    error: {e}");
            }
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
