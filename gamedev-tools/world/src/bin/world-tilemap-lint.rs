use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::read_text;
use gdt_world::tilemap_lint::{lint, parse, LintOptions, Severity};

/// Validate tilemap JSON: layer size mismatches, unknown tile ids, collision holes,
/// border leaks, spawns inside walls, out-of-bounds and unreachable objects.
/// Exits 1 if any error (or, with --strict, any warning) is found.
#[derive(Parser, Debug)]
#[command(name = "world-tilemap-lint", version)]
struct Args {
    /// One or more tilemap JSON files.
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    /// Allow walkable cells on the map border.
    #[arg(long)]
    allow_open_border: bool,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let opts = LintOptions {
        allow_open_border: a.allow_open_border,
    };
    let mut all_ok = true;
    let mut reports = Vec::new();
    for f in &a.files {
        let m = parse(&read_text(f)?).map_err(|e| anyhow::anyhow!("{}: {e}", f.display()))?;
        let issues = lint(&m, &opts);
        let errors = issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count();
        let warnings = issues.len() - errors;
        let ok = errors == 0 && (!a.strict || warnings == 0);
        all_ok &= ok;
        if a.json {
            reports.push(
                serde_json::json!({ "file": f.display().to_string(), "ok": ok,
                "errors": errors, "warnings": warnings, "issues": issues }),
            );
        } else {
            println!(
                "{}: {} error(s), {} warning(s) [{}]",
                f.display(),
                errors,
                warnings,
                if ok { "ok" } else { "FAIL" }
            );
            for i in &issues {
                let sev = match i.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                };
                println!("  {sev:<7} {:<22} {}", i.code, i.message);
            }
        }
    }
    if a.json {
        gdt_world::cli::print_json(&serde_json::json!({ "ok": all_ok, "files": reports }))?;
    }
    Ok(all_ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
