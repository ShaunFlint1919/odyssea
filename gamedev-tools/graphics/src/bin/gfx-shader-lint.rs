//! Lint WGSL / GLSL shaders: include resolution, buffer layouts, bindings.

use anyhow::Context;
use clap::Parser;
use gdt_graphics::common::finish;
use gdt_graphics::shader_lint::{lint, padding_warnings, Lang, Severity};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Resolve #include in WGSL/GLSL shaders, check uniform/storage buffer layouts and bindings",
    long_about = "Resolves #include / #import directives (relative to the including file, then -I dirs), \
detecting include cycles and missing files. Computes std140/std430 (GLSL) and WGSL uniform/storage \
layouts, reporting implicit padding and invalid uniform array strides. Reports binding collisions \
(same group/set + binding, different resource) and bindings never referenced.\n\n\
Exit codes: 0 clean, 1 errors found (or warnings with --strict), 2 usage/IO error."
)]
struct Cli {
    /// Shader entry files (.wgsl, .glsl, .vert, .frag, .comp ...).
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Additional include directories.
    #[arg(short = 'I', long = "include")]
    include: Vec<PathBuf>,
    /// Force the language instead of detecting it from the extension.
    #[arg(long, value_enum)]
    lang: Option<LangArg>,
    /// Treat warnings (unused bindings, implicit padding) as failures.
    #[arg(long)]
    strict: bool,
    /// Do not report implicit padding warnings.
    #[arg(long)]
    no_padding: bool,
    /// Print the computed buffer layouts.
    #[arg(long)]
    layout: bool,
    /// Machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum LangArg {
    Wgsl,
    Glsl,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let lang = cli.lang.map(|l| match l {
        LangArg::Wgsl => Lang::Wgsl,
        LangArg::Glsl => Lang::Glsl,
    });
    let mut all_ok = true;
    let mut reports = Vec::new();
    for f in &cli.files {
        let mut r =
            lint(f, &cli.include, lang).with_context(|| format!("linting {}", f.display()))?;
        if !cli.no_padding {
            padding_warnings(&mut r);
        }
        let ok = r.errors == 0 && (!cli.strict || r.warnings == 0);
        all_ok &= ok;
        if !cli.json {
            println!(
                "{} ({:?}, {} file(s), {} binding(s)): {} error(s), {} warning(s) -> {}",
                f.display(),
                r.lang,
                r.files.len(),
                r.bindings.len(),
                r.errors,
                r.warnings,
                if ok { "PASS" } else { "FAIL" }
            );
            for d in &r.diagnostics {
                let sev = match d.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                };
                println!("  {sev}[{}] {}:{}: {}", d.code, d.file, d.line, d.message);
            }
            if cli.layout {
                for l in &r.layouts {
                    println!("  layout {} ({}, {} bytes)", l.binding, l.rule, l.size);
                    for fl in &l.fields {
                        println!(
                            "    {:>5} {:>5} {:>4}  {:<16} {}{}",
                            fl.offset,
                            fl.size,
                            fl.align,
                            fl.name,
                            fl.ty,
                            if fl.padding_before > 0 {
                                format!("  (+{} pad)", fl.padding_before)
                            } else {
                                String::new()
                            }
                        );
                    }
                }
            }
        }
        reports.push(r);
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    }
    Ok(all_ok)
}
