//! ship-patch: binary patch generator / applier with verification hashes.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use gdt_build::common::{
    atomic_write, read_bytes, run_main, to_json_pretty, EXIT_ERROR, EXIT_FAIL, EXIT_OK,
};
use gdt_build::patch::{apply, decode_ops, header, make, PatchError, PatchOp};
use gdt_build::sizetrend::human;

/// Generate and apply binary delta patches (rolling-hash block matching,
/// COPY/INSERT ops, deflate) with source and output hash verification.
#[derive(Parser)]
#[command(name = "ship-patch", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a patch turning OLD into NEW.
    Make {
        old: PathBuf,
        new: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        /// Block size for matching.
        #[arg(long, default_value_t = 64)]
        block: u32,
        #[arg(long)]
        json: bool,
    },
    /// Apply PATCH to OLD, writing the verified result.
    Apply {
        old: PathBuf,
        patch: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Show patch header and op summary.
    Info {
        patch: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    run_main(|| match Cli::parse().cmd {
        Cmd::Make {
            old,
            new,
            out,
            block,
            json,
        } => {
            let (o, n) = (read_bytes(&old)?, read_bytes(&new)?);
            let (patch, st) = make(&o, &n, block);
            atomic_write(&out, &patch)?;
            if json {
                println!("{}", to_json_pretty(&st));
            } else {
                println!("patch {} written", out.display());
                println!(
                    "  ops: {} copy ({}), {} insert ({})",
                    st.copy_ops,
                    human(st.copied_bytes as f64),
                    st.insert_ops,
                    human(st.inserted_bytes as f64)
                );
                println!(
                    "  patch {} vs full download {} ({:.1}% saved)",
                    human(st.patch_size as f64),
                    human(st.full_download_size as f64),
                    st.savings_percent
                );
            }
            Ok(EXIT_OK)
        }
        Cmd::Apply { old, patch, out } => {
            let (o, p) = (read_bytes(&old)?, read_bytes(&patch)?);
            match apply(&o, &p) {
                Ok(n) => {
                    atomic_write(&out, &n)?;
                    println!("applied: {} ({} bytes, verified)", out.display(), n.len());
                    Ok(EXIT_OK)
                }
                Err(
                    e @ (PatchError::SourceMismatch { .. } | PatchError::OutputMismatch { .. }),
                ) => {
                    eprintln!("verification failed: {e}");
                    Ok(EXIT_FAIL)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    Ok(EXIT_ERROR)
                }
            }
        }
        Cmd::Info { patch, json } => {
            let p = read_bytes(&patch)?;
            let h = header(&p)?;
            let ops = decode_ops(&p)?;
            let copies = ops
                .iter()
                .filter(|o| matches!(o, PatchOp::Copy { .. }))
                .count();
            if json {
                let v = serde_json::json!({"header": h, "ops": ops.len(), "copy_ops": copies, "size": p.len()});
                println!("{}", to_json_pretty(&v));
            } else {
                println!("{}: {} bytes", patch.display(), p.len());
                println!(
                    "  old {} bytes ({})  new {} bytes ({})",
                    h.old_len, h.old_hash, h.new_len, h.new_hash
                );
                println!(
                    "  block {}  ops {} ({} copy, {} insert)",
                    h.block_size,
                    ops.len(),
                    copies,
                    ops.len() - copies
                );
            }
            Ok(EXIT_OK)
        }
    })
}
