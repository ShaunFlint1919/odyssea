//! Validate and repair normal/tangent frames in glTF meshes.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json, write_bytes};
use gdt_assets3d::gltf::Gltf;
use gdt_assets3d::tangent_check::{check, fix, FrameReport};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Check normals/tangents: unit length, orthogonality, handedness, mirrored UV seams; fix-up",
    long_about = "Per primitive: non-unit normals/tangents, |N.T| > 10*eps, tangent.w not +-1, corners whose \
w disagrees with the UV winding, triangles mixing handedness, mirrored and degenerate UV triangles.\n\
--fix OUT re-normalises normals, Gram-Schmidt orthogonalises tangents and recomputes w (or \
regenerates tangents with --regenerate), rewriting FLOAT accessors in place.\n\n\
Exit codes: 0 ok, 1 frame errors (in the fixed output when --fix is given), 2 usage/IO/parse error."
)]
struct Cli {
    file: PathBuf,
    #[arg(long, default_value_t = 1e-3)]
    eps: f32,
    /// Write a repaired GLB.
    #[arg(long)]
    fix: Option<PathBuf>,
    /// With --fix: rebuild tangents from UVs instead of orthogonalising.
    #[arg(long)]
    regenerate: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct PrimReport {
    mesh: usize,
    primitive: usize,
    report: FrameReport,
    after_fix: Option<FrameReport>,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut g = Gltf::load(&cli.file).with_context(|| format!("loading {}", cli.file.display()))?;
    let mut reports = Vec::new();
    for (m, p) in g.primitives() {
        let mut t = g.tri_mesh(m, p)?;
        let report = check(&t, cli.eps);
        let mut after_fix = None;
        if cli.fix.is_some() {
            fix(&mut t, cli.regenerate);
            let flat3 = |v: &Vec<[f32; 3]>| v.iter().flatten().copied().collect::<Vec<f32>>();
            if let (Some(a), Some(n)) = (g.attribute(m, p, "NORMAL"), &t.normals) {
                g.write_f32(a, &flat3(n))
                    .context("rewriting NORMAL (must be FLOAT)")?;
            }
            if let (Some(a), Some(tg)) = (g.attribute(m, p, "TANGENT"), &t.tangents) {
                let flat: Vec<f32> = tg.iter().flatten().copied().collect();
                g.write_f32(a, &flat)
                    .context("rewriting TANGENT (must be FLOAT)")?;
            }
            after_fix = Some(check(&g.tri_mesh(m, p)?, cli.eps));
        }
        reports.push(PrimReport {
            mesh: m,
            primitive: p,
            report,
            after_fix,
        });
    }
    if let Some(out) = &cli.fix {
        write_bytes(out, &g.to_glb()?)?;
    }
    let ok = reports
        .iter()
        .all(|r| r.after_fix.as_ref().unwrap_or(&r.report).errors() == 0);
    if cli.json {
        print_json(&reports);
    } else {
        println!("{}", cli.file.display());
        for r in &reports {
            let s = &r.report;
            println!(
                "  mesh {} prim {}: {} verts  N {} T {} UV {}  non-unit N {} T {}  non-ortho {} (max |N.T| {:.4})  bad w {}  handedness mismatches {}  mixed tris {}  mirrored UV tris {}  degenerate UV tris {}",
                r.mesh, r.primitive, s.vertices, s.has_normals, s.has_tangents, s.has_uvs, s.non_unit_normals,
                s.non_unit_tangents, s.non_orthogonal, s.max_abs_dot, s.bad_w, s.handedness_mismatch,
                s.mixed_handedness_tris, s.mirrored_uv_tris, s.degenerate_uv_tris
            );
            if let Some(a) = &r.after_fix {
                println!("    after fix: {} errors", a.errors());
            }
        }
        if let Some(o) = &cli.fix {
            println!("  wrote {}", o.display());
        }
        println!("  {}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
