//! Generate LOD meshes from an OBJ with quadric error metrics.

use clap::Parser;
use gdt_graphics::common::{finish, load_obj, write_obj, write_text};
use gdt_graphics::lod::build_lods;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Simplify an OBJ mesh into LODs with quadric error metrics and report the error per LOD",
    long_about = "Garland-Heckbert edge collapse with optimal vertex placement, boundary preservation, \
link-condition and normal-flip rejection. Each LOD is measured by the distance from source vertices to \
the simplified surface (absolute and % of the bounding-box diagonal). UVs/normals are not preserved.\n\n\
Exit codes: 0 ok, 1 a LOD exceeds --max-error-pct, 2 usage/IO error."
)]
struct Cli {
    input: PathBuf,
    /// Target triangle ratios relative to the source, e.g. 0.5,0.25,0.1
    #[arg(long, value_delimiter = ',', default_value = "0.5,0.25,0.125")]
    ratios: Vec<f64>,
    /// Directory for <stem>_lod<N>.obj outputs (omit to only report).
    #[arg(short, long)]
    out_dir: Option<PathBuf>,
    /// Weight of the boundary-preserving constraint planes.
    #[arg(long, default_value_t = 100.0)]
    boundary_weight: f64,
    /// Fail if any LOD deviates by more than this % of the bbox diagonal.
    #[arg(long)]
    max_error_pct: Option<f64>,
    /// Maximum number of source vertices sampled for the error metric.
    #[arg(long, default_value_t = 4000)]
    samples: usize,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mesh = load_obj(&cli.input)?;
    let lods = build_lods(&mesh, &cli.ratios, cli.boundary_weight, cli.samples)?;
    let mut files = Vec::new();
    if let Some(dir) = &cli.out_dir {
        let stem = cli
            .input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("mesh");
        for (i, (_, m)) in lods.iter().enumerate() {
            let p = dir.join(format!("{stem}_lod{}.obj", i + 1));
            write_text(&p, &write_obj(m))?;
            files.push(p.display().to_string());
        }
    }
    let fails: Vec<usize> = lods
        .iter()
        .enumerate()
        .filter(|(_, (l, _))| cli.max_error_pct.is_some_and(|m| l.max_error_pct > m))
        .map(|(i, _)| i + 1)
        .collect();
    if cli.json {
        let levels: Vec<_> = lods.iter().map(|(l, _)| l).collect();
        let v = serde_json::json!({"source_triangles": mesh.tris.len(), "lods": levels, "files": files, "failed_lods": fails});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {} vertices, {} triangles",
            cli.input.display(),
            mesh.positions.len(),
            mesh.tris.len()
        );
        println!(
            "  {:<5} {:>6} {:>8} {:>8} {:>11} {:>11} {:>8}",
            "lod", "ratio", "tris", "verts", "max err", "mean err", "% diag"
        );
        for (i, (l, _)) in lods.iter().enumerate() {
            println!(
                "  {:<5} {:>6.3} {:>8} {:>8} {:>11.5} {:>11.5} {:>7.3}%{}",
                i + 1,
                l.ratio,
                l.triangles,
                l.vertices,
                l.max_error,
                l.mean_error,
                l.max_error_pct,
                if fails.contains(&(i + 1)) {
                    "  FAIL"
                } else {
                    ""
                }
            );
        }
        for f in &files {
            println!("  wrote {f}");
        }
    }
    Ok(fails.is_empty())
}
