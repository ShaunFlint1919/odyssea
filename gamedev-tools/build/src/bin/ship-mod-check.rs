//! ship-mod-check: mod package validator and dependency resolver.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_build::common::{exit_for, run_main, to_json_pretty, Version};
use gdt_build::modcheck::{check_all, discover, render, Policy};

/// Validate mod packages (manifest, version ranges, forbidden files, path
/// traversal) and resolve dependencies/conflicts across the whole set.
#[derive(Parser)]
#[command(name = "ship-mod-check", version)]
struct Cli {
    /// Mod directories, or directories containing mod directories.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Game version mods are checked against.
    #[arg(long)]
    game_version: String,
    /// Maximum package size in bytes.
    #[arg(long)]
    max_bytes: Option<u64>,
    /// Additional forbidden file extension. Repeatable.
    #[arg(long = "forbid-ext")]
    forbid_ext: Vec<String>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let game = Version::parse(&cli.game_version)?;
        let mut policy = Policy {
            max_bytes: cli.max_bytes,
            ..Policy::default()
        };
        policy.forbidden_ext.extend(
            cli.forbid_ext
                .iter()
                .map(|e| e.trim_start_matches('.').to_ascii_lowercase()),
        );
        let dirs = discover(&cli.paths)?;
        let rep = check_all(&dirs, game, &policy)?;
        if cli.json {
            println!("{}", to_json_pretty(&rep));
        } else {
            print!("{}", render(&rep));
        }
        Ok(exit_for(rep.passed))
    })
}
