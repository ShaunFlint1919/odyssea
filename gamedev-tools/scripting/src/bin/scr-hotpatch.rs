//! scr-hotpatch: diff data directories into RFC 6902-style patches, apply
//! them, and merge concurrent patches with conflict detection.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::patch::{apply, diff, load_tree, rebase, split_pointer, Op};
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "scr-hotpatch",
    about = "Generate, apply and merge data hot-patches"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Diff two data directories into a patch.
    Diff {
        old: PathBuf,
        new: PathBuf,
        /// Guard replaces/removes with `test` ops so stale patches fail.
        #[arg(long)]
        tests: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Apply a patch to a data directory, writing results to --out-dir.
    Apply {
        base: PathBuf,
        patch: PathBuf,
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Rebase `theirs` over `ours` (both made against `base`) and merge.
    Merge {
        base: PathBuf,
        ours: PathBuf,
        theirs: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn load_patch(p: &Path) -> Result<Vec<Op>> {
    serde_json::from_str(&cli::read(p)?)
        .with_context(|| format!("{}: not a JSON patch", p.display()))
}

fn tree(p: &Path) -> Result<Json> {
    load_tree(p).with_context(|| format!("cannot load data directory {}", p.display()))
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Diff {
            old,
            new,
            tests,
            out,
        } => {
            let ops = diff(&tree(&old)?, &tree(&new)?, tests);
            let mut per_file: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
            for o in &ops {
                let f = split_pointer(&o.path).first().cloned().unwrap_or_default();
                *per_file
                    .entry(f)
                    .or_default()
                    .entry(o.op.clone())
                    .or_default() += 1;
            }
            let text = serde_json::to_string_pretty(&ops)?;
            if let Some(p) = &out {
                cli::write(p, text.as_bytes())?;
            }
            if cli.json {
                cli::print_json(&json!({"ops": ops.len(), "bytes": text.len(), "files": per_file}));
            } else {
                if out.is_none() {
                    println!("{text}");
                }
                for (f, counts) in &per_file {
                    let c: Vec<String> = counts.iter().map(|(k, v)| format!("{v} {k}")).collect();
                    eprintln!("{f}: {}", c.join(", "));
                }
                eprintln!("{} op(s), {} bytes", ops.len(), text.len());
            }
            Ok(EXIT_OK)
        }
        Cmd::Apply {
            base,
            patch,
            out_dir,
        } => {
            let ops = load_patch(&patch)?;
            match apply(&tree(&base)?, &ops) {
                Ok(doc) => {
                    let files = doc.as_object().cloned().unwrap_or_default();
                    for (name, v) in &files {
                        cli::write(
                            &out_dir.join(name),
                            serde_json::to_string_pretty(v)?.as_bytes(),
                        )?;
                    }
                    if cli.json {
                        cli::print_json(
                            &json!({"ok": true, "ops": ops.len(), "files": files.len()}),
                        );
                    } else {
                        println!(
                            "applied {} op(s); wrote {} file(s) to {}",
                            ops.len(),
                            files.len(),
                            out_dir.display()
                        );
                    }
                    Ok(EXIT_OK)
                }
                Err(e) => {
                    if cli.json {
                        cli::print_json(
                            &json!({"ok": false, "error": e.to_string(), "op_index": e.index}),
                        );
                    } else {
                        eprintln!("{}: {e}", patch.display());
                    }
                    Ok(EXIT_CHECK)
                }
            }
        }
        Cmd::Merge {
            base,
            ours,
            theirs,
            out,
        } => {
            let base_doc = tree(&base)?;
            let (a, b) = (load_patch(&ours)?, load_patch(&theirs)?);
            let (rebased, conflicts) = rebase(&base_doc, &a, &b);
            let mut merged = a.clone();
            merged.extend(rebased);
            let verify = if conflicts.is_empty() {
                apply(&base_doc, &merged).err().map(|e| e.to_string())
            } else {
                None
            };
            let ok = conflicts.is_empty() && verify.is_none();
            if ok {
                if let Some(p) = &out {
                    cli::write(p, serde_json::to_string_pretty(&merged)?.as_bytes())?;
                }
            }
            if cli.json {
                cli::print_json(
                    &json!({"ok": ok, "merged_ops": merged.len(), "conflicts": conflicts, "verify_error": verify}),
                );
            } else {
                for c in &conflicts {
                    let ours_op = c
                        .ours
                        .map(|i| format!("ours #{i}"))
                        .unwrap_or_else(|| "ours".into());
                    println!(
                        "{}: conflict: {} ({ours_op} vs theirs #{}): {}",
                        theirs.display(),
                        c.path,
                        c.theirs,
                        c.reason
                    );
                }
                if let Some(v) = &verify {
                    println!("merged patch does not apply: {v}");
                }
                if ok {
                    println!(
                        "merged {} + {} op(s) into {} op(s), no conflicts",
                        a.len(),
                        b.len(),
                        merged.len()
                    );
                }
            }
            Ok(if ok { EXIT_OK } else { EXIT_CHECK })
        }
    }
}
