//! scr-lint: style and correctness linter for scr scripts, with autofix.

use anyhow::Result;
use clap::Parser;
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::diag::Diagnostic;
use gdt_scripting::lint::{fix_to_fixpoint, lint};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-lint",
    about = "Lint scr scripts (unused vars, shadowing, constant conditions, unreachable code) with autofix"
)]
struct Cli {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Apply safe fixes in place (or into --out-dir).
    #[arg(long)]
    fix: bool,
    /// Write fixed files here instead of overwriting the inputs.
    #[arg(long)]
    out_dir: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    let mut all: Vec<Diagnostic> = Vec::new();
    let mut fixed_files = Vec::new();
    let mut fixable = 0usize;
    for path in &cli.files {
        let file = path.display().to_string();
        let mut src = cli::read(path)?;
        let prog = match gdt_scripting::lang::parser::parse(&src) {
            Ok(p) => p,
            Err(e) => {
                all.push(Diagnostic::error(&file, e.line, e.col, "parse", e.msg));
                continue;
            }
        };
        let (diags, fixes) = lint(&file, &prog);
        fixable += fixes.len();
        if cli.fix && !fixes.is_empty() {
            src = fix_to_fixpoint(&src, &file).map_err(anyhow::Error::msg)?;
            let target = match &cli.out_dir {
                Some(d) => d.join(path.file_name().unwrap_or_default()),
                None => path.clone(),
            };
            cli::write(&target, src.as_bytes())?;
            fixed_files.push(target.display().to_string());
            // Report only what remains after fixing.
            let prog =
                gdt_scripting::lang::parser::parse(&src).map_err(|e| anyhow::anyhow!("{e}"))?;
            let shown = target.display().to_string();
            all.extend(lint(&shown, &prog).0);
        } else {
            all.extend(diags);
        }
    }
    let failing = all
        .iter()
        .filter(|d| d.severity >= gdt_scripting::diag::Severity::Warning)
        .count();
    if cli.json {
        cli::print_json(
            &json!({"diagnostics": all, "fixable": fixable, "fixed_files": fixed_files}),
        );
    } else {
        for d in &all {
            println!("{d}");
        }
        for f in &fixed_files {
            println!("fixed {f}");
        }
        println!(
            "{} file(s), {failing} problem(s), {fixable} auto-fixable",
            cli.files.len()
        );
    }
    Ok(if failing > 0 { EXIT_CHECK } else { EXIT_OK })
}
