//! ship-store-meta: store metadata and achievements validator.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use gdt_build::common::{exit_for, read_json, read_toml, run_main, to_json_pretty};
use gdt_build::storemeta::{check, render, RulesFile, StoreMeta};

/// Validate store metadata (localized text limits, required locales, icon
/// sizes from PNG headers) and achievements (ids, hidden descriptions,
/// icons, points cap) against per-store rules.
#[derive(Parser)]
#[command(name = "ship-store-meta", version)]
struct Cli {
    /// Store metadata JSON.
    meta: PathBuf,
    /// Store rules TOML ([store.<name>] tables).
    #[arg(short, long)]
    rules: PathBuf,
    /// Only check these stores. Repeatable.
    #[arg(long = "store")]
    stores: Vec<String>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let rules: RulesFile = read_toml(&cli.rules)?;
        for s in &cli.stores {
            if !rules.store.contains_key(s) {
                anyhow::bail!("unknown store '{s}'");
            }
        }
        let meta: StoreMeta = read_json(&cli.meta)?;
        let base = cli.meta.parent().unwrap_or(Path::new("."));
        let rep = check(&rules, &meta, base, &cli.stores);
        if cli.json {
            println!("{}", to_json_pretty(&rep));
        } else {
            print!("{}", render(&rep));
        }
        Ok(exit_for(rep.passed))
    })
}
