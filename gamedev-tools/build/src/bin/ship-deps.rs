//! ship-deps: asset dependency graph builder (missing refs, dead assets, cycles, DOT).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Parser;
use gdt_build::common::{atomic_write, exit_for, read_toml, run_main, to_json_pretty};
use gdt_build::deps::{analyze, to_dot, DepsConfig};

/// Build the asset dependency graph of a project tree and report missing
/// references, dead (unreachable) assets and reference cycles.
#[derive(Parser)]
#[command(name = "ship-deps", version)]
struct Cli {
    /// Project root directory to scan.
    root: PathBuf,
    /// Config TOML (roots, scan globs, json_keys, [[pattern]] prefixes).
    #[arg(short, long)]
    config: PathBuf,
    /// Write the graph in Graphviz DOT format to this file.
    #[arg(long)]
    dot: Option<PathBuf>,
    /// Treat dead assets as failures (overrides config).
    #[arg(long)]
    fail_on_dead: bool,
    /// Emit a JSON report.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let mut cfg: DepsConfig = read_toml(&cli.config)?;
        cfg.fail_on_dead |= cli.fail_on_dead;
        let rep = analyze(&cli.root, &cfg).context("analyzing project")?;
        if let Some(p) = &cli.dot {
            atomic_write(p, to_dot(&rep).as_bytes())?;
        }
        if cli.json {
            println!("{}", to_json_pretty(&rep));
        } else {
            println!("{} files, {} references", rep.files, rep.edges.len());
            for m in &rep.missing {
                println!("  MISSING {} -> {}", m.from, m.to);
            }
            for c in &rep.cycles {
                println!("  CYCLE   {}", c.join(" <-> "));
            }
            for d in &rep.dead {
                println!("  DEAD    {d}");
            }
            println!("{}", if rep.passed { "PASSED" } else { "FAILED" });
        }
        Ok(exit_for(rep.passed))
    })
}
