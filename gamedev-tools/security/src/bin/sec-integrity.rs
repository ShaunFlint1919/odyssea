//! sec-integrity: signed SHA-256/Merkle asset manifests and verification.
use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_security::common::{finish, load_key, read_json, to_json, write_json};
use gdt_security::integrity::{authenticate, build, diff, scan, Manifest};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "sec-integrity",
    version,
    about = "Asset integrity manifests: parallel SHA-256 per file, Merkle root, HMAC-signed manifest; verify reports modified/missing/extra files"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Hash a data directory and write a signed manifest
    Manifest {
        dir: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Verify a directory against a signed manifest; exit 1 on any difference or bad signature
    Verify {
        dir: PathBuf,
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Manifest {
            dir,
            key,
            out,
            json,
        } => {
            let k = load_key(&key)?;
            let start = Instant::now();
            let m = build(&dir, &k)?;
            write_json(&out, &m)?;
            let bytes: u64 = m.files.iter().map(|f| f.size).sum();
            if json {
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "files": m.files.len(), "bytes": bytes, "root": m.root, "manifest": out.display().to_string() })
                    )
                );
            } else {
                println!(
                    "hashed {} files ({} bytes) in {:.1} ms; root {}\nmanifest written to {}",
                    m.files.len(),
                    bytes,
                    start.elapsed().as_secs_f64() * 1000.0,
                    m.root,
                    out.display()
                );
            }
            Ok(true)
        }
        Cmd::Verify {
            dir,
            manifest,
            key,
            json,
        } => {
            let k = load_key(&key)?;
            let m: Manifest = read_json(&manifest)?;
            if let Err(why) = authenticate(&m, &k) {
                if json {
                    println!(
                        "{}",
                        to_json(&serde_json::json!({ "ok": false, "signature": why }))
                    );
                } else {
                    println!("REJECTED manifest: {why}");
                }
                return Ok(false);
            }
            let d = diff(&m.files, &scan(&dir)?);
            if json {
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "ok": d.clean(), "signature": "valid", "root": m.root, "diff": d })
                    )
                );
            } else {
                println!("manifest signature valid; root {}", m.root);
                for p in &d.modified {
                    println!("  MODIFIED {p}");
                }
                for p in &d.missing {
                    println!("  MISSING  {p}");
                }
                for p in &d.extra {
                    println!("  EXTRA    {p}");
                }
                println!(
                    "{} unchanged, {} modified, {} missing, {} extra -> {}",
                    d.unchanged,
                    d.modified.len(),
                    d.missing.len(),
                    d.extra.len(),
                    if d.clean() { "OK" } else { "FAIL" }
                );
            }
            Ok(d.clean())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
