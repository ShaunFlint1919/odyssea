use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::common::{format_issues, read_text, to_json, write_text, Severity};
use gdt_levels_voxel::ldtk;

/// Validate an LDtk project (.ldtk JSON): IntGrid sizes/values, layer and entity
/// definitions, duplicate iids, required and null fields, dangling EntityRef fields and
/// world-layout level overlaps. Optionally export every level in the neutral lvx format.
/// Exit codes: 0 valid, 1 validation errors, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-ldtk", version)]
struct Args {
    /// LDtk project file.
    project: PathBuf,
    /// Write all levels (neutral format, with world positions) here; only when valid.
    #[arg(long)]
    export: Option<PathBuf>,
    /// Treat warnings as errors.
    #[arg(long)]
    strict: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let p = ldtk::parse(&read_text(&a.project)?)?;
    let an = ldtk::analyze(&p);
    let ok = an.ok && !(a.strict && an.issues.iter().any(|i| i.severity == Severity::Warning));
    if let (Some(path), true) = (&a.export, an.ok) {
        let mut levels = Vec::new();
        for (l, _) in ldtk::all_levels(&p) {
            if l.layer_instances.is_some() {
                levels.push(serde_json::json!({
                    "world_x": l.world_x, "world_y": l.world_y,
                    "level": ldtk::to_level(&p, Some(&l.identifier))?,
                }));
            }
        }
        write_text(
            path,
            &to_json(&serde_json::json!({"format": "lvx-world", "levels": levels})),
        )?;
    }
    if a.json {
        print!("{}", to_json(&an));
    } else {
        let s = &an.stats;
        println!(
            "{} (LDtk {}): {} levels, {} layers, {} entities, {} IntGrid cells, {} entity refs",
            a.project.display(),
            p.json_version,
            s.levels,
            s.layers,
            s.entities,
            s.intgrid_cells,
            s.entity_refs
        );
        print!("{}", format_issues(&an.issues));
        println!("{}", if ok { "OK" } else { "FAILED" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-ldtk: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
