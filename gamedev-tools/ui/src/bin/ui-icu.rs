//! ui-icu: ICU MessageFormat linter.
use clap::Parser;
use gdt_ui::common::{load_table, report, run_main};
use gdt_ui::icu::lint_tables;
use std::path::PathBuf;

/// Lint ICU MessageFormat strings: syntax (braces, quoting, duplicate cases,
/// unknown types), mandatory `other`, CLDR plural categories required per
/// locale (e.g. one/few/many for ru/pl, six forms for ar), and argument
/// names/types that differ from the source locale.
#[derive(Parser)]
#[command(name = "ui-icu", version)]
struct Cli {
    /// Source-locale table; locale from file stem or locale=path
    #[arg(long)]
    source: String,
    /// Translated tables (locale from file stem or locale=path)
    targets: Vec<String>,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn split(arg: &str) -> (String, PathBuf) {
    match arg.split_once('=') {
        Some((l, p)) => (l.to_string(), PathBuf::from(p)),
        None => {
            let p = PathBuf::from(arg);
            (
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("?")
                    .to_string(),
                p,
            )
        }
    }
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let mut tables = Vec::new();
        for a in std::iter::once(&cli.source).chain(cli.targets.iter()) {
            let (loc, p) = split(a);
            tables.push((loc, load_table(&p)?));
        }
        let issues = lint_tables(&tables);
        if !cli.json {
            let n: usize = tables.iter().map(|(_, t)| t.len()).sum();
            println!("{} message(s) in {} locale(s)", n, tables.len());
        }
        Ok(report("ui-icu", &issues, cli.json, cli.strict))
    })
}
