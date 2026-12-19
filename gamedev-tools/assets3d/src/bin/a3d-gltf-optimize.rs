//! Optimise a glTF/GLB and write a compact GLB.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json, read_bytes, write_bytes};
use gdt_assets3d::gltf::Gltf;
use gdt_assets3d::gltf_optimize::{optimize, OptimizeOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Optimise glTF: prune, dedup materials, weld, Forsyth reorder, quantise, rewrite GLB",
    long_about = "Prunes nodes unreachable from scenes and unused meshes/materials/textures/images/samplers, \
merges identical materials, welds bit-identical vertices, reorders triangles for the vertex cache \
(Forsyth) and vertices for fetch locality, optionally quantises normals/tangents (int8) and UVs \
(uint16) with KHR_mesh_quantization, then re-reads the output and verifies the triangle set.\n\n\
Exit codes: 0 ok, 1 geometry not preserved, 2 usage/IO/parse error."
)]
struct Cli {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long)]
    no_prune: bool,
    #[arg(long)]
    no_dedup: bool,
    #[arg(long)]
    no_weld: bool,
    #[arg(long)]
    no_reorder: bool,
    /// Quantise NORMAL/TANGENT to int8 and TEXCOORD to uint16 (KHR_mesh_quantization).
    #[arg(long)]
    quantize: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let bytes = read_bytes(&cli.input)?;
    let base = cli
        .input
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let g = Gltf::from_bytes(&bytes, &base)
        .with_context(|| format!("loading {}", cli.input.display()))?;
    let opts = OptimizeOptions {
        prune: !cli.no_prune,
        dedup_materials: !cli.no_dedup,
        weld: !cli.no_weld,
        reorder: !cli.no_reorder,
        quantize: cli.quantize,
    };
    let (glb, rep) = optimize(&g, bytes.len(), opts)?;
    write_bytes(&cli.output, &glb)?;
    if cli.json {
        print_json(&rep);
    } else {
        let (b, a) = (&rep.before, &rep.after);
        println!("{} -> {}", cli.input.display(), cli.output.display());
        println!(
            "  bytes      {:>9} -> {:>9} ({:+.1}%)",
            b.bytes,
            a.bytes,
            (a.bytes as f64 / b.bytes.max(1) as f64 - 1.0) * 100.0
        );
        println!(
            "  vertices   {:>9} -> {:>9} ({} welded)",
            b.vertices, a.vertices, rep.vertices_welded
        );
        println!("  triangles  {:>9} -> {:>9}", b.triangles, a.triangles);
        println!(
            "  nodes {} -> {}, meshes {} -> {}, materials {} -> {} ({} merged)",
            b.nodes, a.nodes, b.meshes, a.meshes, b.materials, a.materials, rep.materials_merged
        );
        println!(
            "  accessors {} -> {}, bufferViews {} -> {}",
            b.accessors, a.accessors, b.buffer_views, a.buffer_views
        );
        println!(
            "  ACMR (FIFO16) {:.3} -> {:.3}",
            rep.acmr_before, rep.acmr_after
        );
        if rep.quantized {
            println!(
                "  quantized: max normal error {:.3} deg",
                rep.max_normal_error_deg
            );
        }
        println!("  geometry preserved: {}", rep.geometry_preserved);
        for n in &rep.notes {
            println!("  note: {n}");
        }
    }
    Ok(rep.geometry_preserved)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
