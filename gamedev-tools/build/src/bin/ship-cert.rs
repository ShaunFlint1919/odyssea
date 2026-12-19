//! ship-cert: platform certification-style checklist checker.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use gdt_build::cert::{check, load_config, render, RuleSet};
use gdt_build::common::{atomic_write, exit_for, read_toml, run_main, to_json_pretty};

/// Check a game config (JSON or TOML) against a TOML certification rule set.
#[derive(Parser)]
#[command(name = "ship-cert", version)]
struct Cli {
    /// Game config file (JSON or TOML).
    config: PathBuf,
    /// Rule set TOML ([[rule]] entries).
    #[arg(short, long)]
    rules: PathBuf,
    /// Warnings also fail the check.
    #[arg(long)]
    strict: bool,
    /// Write the JSON report to this file.
    #[arg(short, long)]
    out: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let rules: RuleSet = read_toml(&cli.rules)?;
        let cfg = load_config(&cli.config)?;
        let base = cli.config.parent().unwrap_or(Path::new("."));
        let rep = check(&rules, &cfg, base, cli.strict);
        if let Some(o) = &cli.out {
            atomic_write(o, to_json_pretty(&rep).as_bytes())?;
        }
        if cli.json {
            println!("{}", to_json_pretty(&rep));
        } else {
            print!("{}", render(&rep));
        }
        Ok(exit_for(rep.passed))
    })
}
