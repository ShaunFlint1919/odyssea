//! ship-save-migrate: chained, versioned save-file migrations with validation.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_build::common::{atomic_write, exit_for, read_json, read_toml, run_main, to_json_pretty};
use gdt_build::savemig::{migrate, render, MigrationSet};
use serde_json::Value;

/// Migrate a JSON save file to the target schema version using the chained
/// migrations declared in TOML, then validate it against the target schema.
#[derive(Parser)]
#[command(name = "ship-save-migrate", version)]
struct Cli {
    /// Save file (JSON).
    save: PathBuf,
    /// Migration rules TOML.
    #[arg(short, long)]
    rules: PathBuf,
    /// Output path for the migrated save (written only if valid).
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Show the diff and do not write anything.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let set: MigrationSet = read_toml(&cli.rules)?;
        let save: Value = read_json(&cli.save)?;
        let rep = migrate(&set, &save)?;
        if cli.json {
            println!("{}", to_json_pretty(&rep));
        } else {
            print!("{}", render(&rep, cli.dry_run || cli.out.is_none()));
        }
        if rep.passed && !cli.dry_run {
            if let Some(o) = &cli.out {
                let mut text = to_json_pretty(&rep.output);
                text.push('\n');
                atomic_write(o, text.as_bytes())?;
            }
        }
        Ok(exit_for(rep.passed))
    })
}
