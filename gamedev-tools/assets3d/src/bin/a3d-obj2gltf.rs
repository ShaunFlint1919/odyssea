//! Convert Wavefront OBJ (+MTL) to GLB.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json, read_text, write_bytes};
use gdt_assets3d::obj2gltf::{convert, parse_mtl, parse_obj, ConvertOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Convert OBJ+MTL to GLB with generated normals and tangents",
    long_about = "Triangulates polygons, resolves negative indices, emits one primitive per material with \
de-duplicated vertices, generates smooth normals when missing and angle-weighted tangents when UVs \
exist, and maps MTL Kd/d/Ns/Ke/map_Kd/map_bump to PBR metallic-roughness.\n\n\
Exit codes: 0 ok, 1 --strict and warnings (missing MTL/material, ignored statements), 2 usage/IO/parse error."
)]
struct Cli {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    /// MTL file (default: the OBJ's mtllib, relative to the OBJ).
    #[arg(long)]
    mtl: Option<PathBuf>,
    /// Keep OBJ texture v as-is (default flips v for glTF).
    #[arg(long)]
    no_flip_v: bool,
    #[arg(long)]
    no_tangents: bool,
    /// Fail (exit 1) on warnings.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let text = read_text(&cli.input)?;
    let model = parse_obj(&text).with_context(|| format!("parsing {}", cli.input.display()))?;
    let dir = cli
        .input
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut warnings = Vec::new();
    let mut mats = Vec::new();
    let mtl_paths: Vec<PathBuf> = match &cli.mtl {
        Some(p) => vec![p.clone()],
        None => model.mtllibs.iter().map(|m| dir.join(m)).collect(),
    };
    for p in mtl_paths {
        match read_text(&p) {
            Ok(t) => {
                mats.extend(parse_mtl(&t).with_context(|| format!("parsing {}", p.display()))?)
            }
            Err(e) => warnings.push(format!("cannot read MTL: {e}")),
        }
    }
    let opts = ConvertOptions {
        flip_v: !cli.no_flip_v,
        tangents: !cli.no_tangents,
    };
    let (glb, mut rep) = convert(&model, &mats, opts)?;
    rep.warnings.extend(warnings);
    for m in &rep.missing_materials {
        rep.warnings
            .push(format!("material '{m}' not found in MTL"));
    }
    write_bytes(&cli.output, &glb)?;
    if cli.json {
        print_json(&rep);
    } else {
        println!(
            "{} -> {} ({} bytes)",
            cli.input.display(),
            cli.output.display(),
            glb.len()
        );
        println!(
            "  primitives {}  vertices {}  triangles {}  materials {}",
            rep.primitives, rep.vertices, rep.triangles, rep.materials
        );
        println!(
            "  generated normals {}  generated tangents {}",
            rep.generated_normals, rep.generated_tangents
        );
        for w in &rep.warnings {
            println!("  warning: {w}");
        }
    }
    Ok(!cli.strict || rep.warnings.is_empty())
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
