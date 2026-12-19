//! Validate glTF 2.0 / GLB files.

use anyhow::Context;
use clap::Parser;
use gdt_assets3d::common::{finish, print_json};
use gdt_assets3d::gltf::Gltf;
use gdt_assets3d::gltf_validate::{validate, Issue, Severity};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Validate glTF 2.0 / GLB files",
    long_about = "Checks the GLB container, required properties, buffer/bufferView/accessor bounds and \
alignment, attribute types and counts, index ranges, accessor min/max against data, node hierarchy \
(cycles, multiple parents), material/texture/animation/skin references and unused resources.\n\n\
Exit codes: 0 valid, 1 errors found (or warnings with --strict), 2 usage/IO/parse error."
)]
struct Cli {
    /// .gltf or .glb files.
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    /// Maximum issues printed per file in text mode.
    #[arg(long, default_value_t = 50)]
    max_issues: usize,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct FileReport {
    file: String,
    valid: bool,
    errors: usize,
    warnings: usize,
    issues: Vec<Issue>,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut reports = Vec::new();
    for f in &cli.files {
        let g = Gltf::load(f).with_context(|| format!("loading {}", f.display()))?;
        let issues = validate(&g);
        let errors = issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count();
        let warnings = issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .count();
        reports.push(FileReport {
            file: f.display().to_string(),
            valid: errors == 0 && (!cli.strict || warnings == 0),
            errors,
            warnings,
            issues,
        });
    }
    let ok = reports.iter().all(|r| r.valid);
    if cli.json {
        print_json(&reports);
    } else {
        for r in &reports {
            println!(
                "{}: {} ({} errors, {} warnings)",
                r.file,
                if r.valid { "VALID" } else { "INVALID" },
                r.errors,
                r.warnings
            );
            for i in r.issues.iter().take(cli.max_issues) {
                println!("  {:?} {} {}: {}", i.severity, i.code, i.pointer, i.message);
            }
            if r.issues.len() > cli.max_issues {
                println!("  ... {} more", r.issues.len() - cli.max_issues);
            }
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
