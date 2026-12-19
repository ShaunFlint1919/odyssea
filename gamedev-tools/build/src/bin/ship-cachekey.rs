//! ship-cachekey: deterministic build-cache keys and key-change explanations.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use gdt_build::cachekey::{
    compute, explain, parse_override, render_explanation, CacheManifest, KeyRecord,
};
use gdt_build::common::{
    atomic_write, exit_for, read_json, read_toml, run_main, to_json_pretty, EXIT_FAIL, EXIT_OK,
};

/// Compute deterministic build-cache keys from inputs, tool versions and
/// settings, and explain why a key changed between two records.
#[derive(Parser)]
#[command(name = "ship-cachekey", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compute the key for a cache manifest.
    Key {
        manifest: PathBuf,
        /// Override a setting (key=value, value parsed as TOML). Repeatable.
        #[arg(long = "set")]
        overrides: Vec<String>,
        /// Write the full key record (JSON) to this path.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Fail (exit 1) unless the key equals this value.
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Explain the difference between two key records.
    Explain {
        old: PathBuf,
        new: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    run_main(|| match Cli::parse().cmd {
        Cmd::Key {
            manifest,
            overrides,
            out,
            expect,
            json,
        } => {
            let mut m: CacheManifest = read_toml(&manifest)?;
            for o in &overrides {
                let (k, v) = parse_override(o)?;
                m.settings.insert(k, v);
            }
            let rec = compute(&m, &manifest)?;
            if let Some(p) = &out {
                atomic_write(p, to_json_pretty(&rec).as_bytes())?;
            }
            if json {
                println!("{}", to_json_pretty(&rec));
            } else {
                println!("{} {}", rec.key, rec.name);
                println!("  {} component(s)", rec.components.len());
            }
            match expect {
                Some(e) if e.trim() != rec.key => {
                    eprintln!("key mismatch: expected {e}, got {}", rec.key);
                    Ok(EXIT_FAIL)
                }
                _ => Ok(EXIT_OK),
            }
        }
        Cmd::Explain { old, new, json } => {
            let a: KeyRecord = read_json(&old)?;
            let b: KeyRecord = read_json(&new)?;
            let e = explain(&a, &b);
            if json {
                println!("{}", to_json_pretty(&e));
            } else {
                print!("{}", render_explanation(&e));
            }
            Ok(exit_for(e.same))
        }
    })
}
