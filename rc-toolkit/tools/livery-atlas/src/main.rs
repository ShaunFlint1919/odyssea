//! `livery-atlas` CLI.
//!
//! Exit codes: 0 = atlas written, 1 = packing/validation failed, 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use livery_atlas::{build, load_entries, write, AtlasConfig};
use rc_core::diag::{has_errors, print_human};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "livery-atlas",
    version,
    about = "Pack decals, swatches, badges and icons into texture atlases"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build atlas pages + metadata JSON from a TOML config.
    Build {
        #[arg(short, long)]
        config: PathBuf,
        /// Override output directory.
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[arg(long)]
        max_size: Option<u32>,
        #[arg(long)]
        max_pages: Option<usize>,
    },
    /// Validate inputs and report whether they would fit, without writing.
    Check {
        #[arg(short, long)]
        config: PathBuf,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let (config, out, write_out, max_size, max_pages) = match cli.cmd {
        Cmd::Build {
            config,
            out,
            max_size,
            max_pages,
        } => (config, out, true, max_size, max_pages),
        Cmd::Check { config } => (config, None, false, None, None),
    };
    let text = std::fs::read_to_string(&config)
        .with_context(|| format!("reading {}", config.display()))?;
    let mut cfg: AtlasConfig =
        toml::from_str(&text).with_context(|| format!("parsing {}", config.display()))?;
    if let Some(m) = max_size {
        cfg.max_size = m;
    }
    if let Some(m) = max_pages {
        cfg.max_pages = m;
    }
    // Input paths in the config resolve against the current directory (run
    // from the workspace root), matching every other tool in the kit.
    let base = std::env::current_dir()?;
    let (entries, mut diags) = load_entries(&cfg, &base)?;
    if entries.is_empty() {
        anyhow::bail!("no input images found (check [[inputs]] dirs)");
    }
    let count = entries.len();
    match build(&cfg, entries) {
        Err(errs) => {
            diags.extend(errs);
            print_human(&diags);
            Ok(false)
        }
        Ok((mut built, more)) => {
            diags.extend(more);
            if !diags.is_empty() {
                print_human(&diags);
            }
            if has_errors(&diags) {
                return Ok(false);
            }
            for p in &built.meta.pages {
                println!(
                    "page {}: {}x{} ({:.0}% filled)",
                    p.file,
                    p.width,
                    p.height,
                    p.fill_ratio * 100.0
                );
            }
            println!("{count} entries, padding {} px", built.meta.padding);
            if write_out {
                let dir = out.unwrap_or_else(|| cfg.output_dir.clone());
                let meta = write(&cfg, &mut built, &dir)?;
                println!("wrote {}", meta.display());
            }
            Ok(true)
        }
    }
}
