//! ui-loc-check: validate translated string tables against the source table.
use anyhow::Context;
use clap::Parser;
use gdt_ui::common::{load_json, load_table, report, run_main};
use gdt_ui::loc_check::{check_table, coverage, Limits, Options};
use std::path::PathBuf;

/// Validate localization tables (JSON or CSV) against the source language:
/// missing/extra keys, placeholder & markup mismatches, untranslated strings,
/// per-key length limits and length expansion.
#[derive(Parser)]
#[command(name = "ui-loc-check", version)]
struct Cli {
    /// Source-language table (e.g. en.json)
    #[arg(long)]
    source: PathBuf,
    /// Translated tables; language is taken from the file stem, or use lang=path
    #[arg(required = true)]
    targets: Vec<String>,
    /// JSON file with per-key max character counts
    #[arg(long)]
    limits: Option<PathBuf>,
    /// Warn when a translation exceeds source length times this ratio
    #[arg(long, default_value_t = 1.5)]
    max_expansion: f64,
    /// Keys allowed to stay identical to the source
    #[arg(long = "allow-identical", value_delimiter = ',')]
    allow_identical: Vec<String>,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let src = load_table(&cli.source)?;
        let limits = match &cli.limits {
            Some(p) => Limits::from_json(&load_json(p)?)
                .map_err(anyhow::Error::msg)
                .with_context(|| p.display().to_string())?,
            None => Limits::default(),
        };
        let opts = Options {
            max_expansion: cli.max_expansion,
            allow_identical: cli.allow_identical.iter().cloned().collect(),
            ..Options::default()
        };
        let mut issues = Vec::new();
        let mut cov = Vec::new();
        for t in &cli.targets {
            let (lang, path) = match t.split_once('=') {
                Some((l, p)) => (l.to_string(), PathBuf::from(p)),
                None => {
                    let p = PathBuf::from(t);
                    let stem = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("?")
                        .to_string();
                    (stem, p)
                }
            };
            let table = load_table(&path)?;
            issues.extend(check_table(&src, &table, &lang, &limits, &opts));
            cov.push(coverage(&src, &table, &lang));
        }
        if !cli.json {
            for c in &cov {
                println!(
                    "coverage {}: {}/{} ({:.1}%)",
                    c.lang, c.translated, c.total, c.percent
                );
            }
        }
        Ok(report("ui-loc-check", &issues, cli.json, cli.strict))
    })
}
