//! Print glTF statistics with optional budgets.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json};
use gdt_assets3d::gltf::Gltf;
use gdt_assets3d::gltf_inspect::{check_budgets, inspect, Budgets};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "glTF statistics: draw calls, triangles, vertices, materials, texture memory, animation, skins",
    long_about = "Traverses the default scene (instancing meshes per node), computes world-space bounds, \
reads PNG/JPEG headers for texture memory (RGBA8 + mips) and prints a per-mesh breakdown.\n\n\
Exit codes: 0 ok, 1 a budget was exceeded, 2 usage/IO/parse error."
)]
struct Cli {
    file: PathBuf,
    #[arg(long)]
    max_draw_calls: Option<usize>,
    #[arg(long)]
    max_triangles: Option<usize>,
    #[arg(long)]
    max_vertices: Option<usize>,
    #[arg(long)]
    max_texture_mb: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let g = Gltf::load(&cli.file).with_context(|| format!("loading {}", cli.file.display()))?;
    let s = inspect(&g);
    let over = check_budgets(
        &s,
        &Budgets {
            max_draw_calls: cli.max_draw_calls,
            max_triangles: cli.max_triangles,
            max_vertices: cli.max_vertices,
            max_texture_mb: cli.max_texture_mb,
        },
    );
    if cli.json {
        print_json(
            &serde_json::json!({"file": cli.file.display().to_string(), "stats": s, "over_budget": over}),
        );
    } else {
        println!("{}", cli.file.display());
        println!(
            "  nodes {}  meshes {}  materials {}  textures {}  images {}  cameras {}",
            s.nodes, s.meshes, s.materials, s.textures, s.images, s.cameras
        );
        println!(
            "  draw calls {}  scene triangles {}  scene vertices {}  (unique: {} tris, {} verts)",
            s.draw_calls,
            s.scene_triangles,
            s.scene_vertices,
            s.unique_triangles,
            s.unique_vertices
        );
        println!(
            "  animations {} ({} channels, {} keyframes)  skins {} ({} joints)",
            s.animations, s.animation_channels, s.keyframes, s.skins, s.joints
        );
        println!(
            "  buffers {:.1} KiB  texture memory {:.1} KiB",
            s.buffer_bytes as f64 / 1024.0,
            s.texture_bytes as f64 / 1024.0
        );
        println!("  bounds {:?} .. {:?}", s.bounds_min, s.bounds_max);
        println!(
            "  {:>4} {:<16} {:>5} {:>8} {:>8} {:>5}  attributes",
            "mesh", "name", "prims", "verts", "tris", "inst"
        );
        for m in &s.mesh_breakdown {
            println!(
                "  {:>4} {:<16} {:>5} {:>8} {:>8} {:>5}  {}",
                m.index,
                m.name,
                m.primitives,
                m.vertices,
                m.triangles,
                m.instances,
                m.attributes.join(",")
            );
        }
        for i in &s.image_breakdown {
            println!("  image {} {}x{} {}", i.index, i.width, i.height, i.mime);
        }
        for o in &over {
            println!("  OVER BUDGET: {o}");
        }
    }
    Ok(over.is_empty())
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
