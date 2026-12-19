//! `tuning-validator` CLI: `check`, `diff`, and `watch` (hot-reload loop).
//!
//! In watch mode, every save is re-validated in milliseconds; when the file is
//! valid it is optionally *published* (atomically copied) to `--publish`, the
//! path the running game hot-reloads from. A broken save never reaches the game.
//!
//! Exit codes: 0 = valid, 1 = validation errors, 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use notify::{RecursiveMode, Watcher};
use rc_core::diag::{has_errors, print_human, Diagnostic, Severity, Tally};
use rc_core::vehicle::TuningFile;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tuning_validator::{diff, validate, Rules};

#[derive(Parser)]
#[command(
    name = "tuning-validator",
    version,
    about = "Validate, diff and hot-reload vehicle & pickup tuning"
)]
struct Cli {
    /// Balance rules TOML (merged over built-in defaults).
    #[arg(long, global = true)]
    rules: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    deny_warnings: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate one or more tuning files (.json or .toml).
    Check {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Also print a diff against this baseline file.
        #[arg(long)]
        baseline: Option<PathBuf>,
    },
    /// Field-level diff between two tuning files.
    Diff { old: PathBuf, new: PathBuf },
    /// Watch a file and re-validate on every save.
    Watch {
        file: PathBuf,
        /// Atomically copy the file here whenever it validates.
        #[arg(long)]
        publish: Option<PathBuf>,
        /// Debounce window for editor save bursts.
        #[arg(long, default_value_t = 150)]
        debounce_ms: u64,
    },
    /// Print the effective rules (defaults merged with --rules) as TOML.
    Rules,
}

enum Outcome {
    Parsed(TuningFile, Vec<Diagnostic>),
    Unparsable(Diagnostic),
}

fn evaluate(path: &Path, rules: &Rules) -> Outcome {
    match TuningFile::load(path) {
        Ok(t) => {
            let d = validate(&t, rules);
            Outcome::Parsed(t, d)
        }
        Err(e) => Outcome::Unparsable(
            Diagnostic::error("E000", e.to_string())
                .hint("fix the syntax error; the last good version stays live"),
        ),
    }
}

fn failed(d: &[Diagnostic], deny_warnings: bool) -> bool {
    has_errors(d) || (deny_warnings && d.iter().any(|x| x.severity == Severity::Warning))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> Result<bool> {
    let rules = match &cli.rules {
        Some(p) => Rules::load(p)?,
        None => Rules::default(),
    };
    match &cli.cmd {
        Cmd::Rules => {
            println!("{}", toml::to_string_pretty(&rules)?);
            Ok(true)
        }
        Cmd::Check { files, baseline } => {
            let mut ok = true;
            let mut json = Vec::new();
            for f in files {
                let (diags, tuning) = match evaluate(f, &rules) {
                    Outcome::Parsed(t, d) => (d, Some(t)),
                    Outcome::Unparsable(d) => (vec![d], None),
                };
                ok &= !failed(&diags, cli.deny_warnings);
                let changes = match (baseline, &tuning) {
                    (Some(b), Some(t)) => {
                        let base = TuningFile::load(b)
                            .with_context(|| format!("loading baseline {}", b.display()))?;
                        diff(&base, t)
                    }
                    _ => vec![],
                };
                if cli.json {
                    json.push(serde_json::json!({
                        "file": f, "tally": Tally::of(&diags), "diagnostics": diags, "changes": changes
                    }));
                } else {
                    eprintln!("== {}", f.display());
                    print_human(&diags);
                    for c in &changes {
                        println!("  {c}");
                    }
                }
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
            Ok(ok)
        }
        Cmd::Diff { old, new } => {
            let a = TuningFile::load(old)?;
            let b = TuningFile::load(new)?;
            let ch = diff(&a, &b);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&ch)?);
            } else if ch.is_empty() {
                println!("no changes");
            } else {
                for c in ch {
                    println!("{c}");
                }
            }
            Ok(true)
        }
        Cmd::Watch {
            file,
            publish,
            debounce_ms,
        } => watch(
            file,
            publish.as_deref(),
            *debounce_ms,
            &rules,
            cli.deny_warnings,
        ),
    }
}

fn publish_atomic(src: &Path, dst: &Path) -> Result<()> {
    let tmp = dst.with_extension("tmp-publish");
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, dst)?;
    Ok(())
}

fn watch(
    file: &Path,
    publish: Option<&Path>,
    debounce_ms: u64,
    rules: &Rules,
    deny_warnings: bool,
) -> Result<bool> {
    let file =
        std::fs::canonicalize(file).with_context(|| format!("resolving {}", file.display()))?;
    let dir = file
        .parent()
        .context("file has no parent directory")?
        .to_path_buf();
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            let _ = tx.send(ev);
        }
    })?;
    // Watch the directory: editors often save via rename, which drops a
    // watch placed on the file itself.
    watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    eprintln!("watching {} (Ctrl-C to stop)", file.display());

    let mut last_good: Option<TuningFile> = None;
    let check = |last_good: &mut Option<TuningFile>| {
        let started = Instant::now();
        let stamp = chrono_like_now();
        match evaluate(&file, rules) {
            Outcome::Unparsable(d) => {
                eprintln!("[{stamp}] ✗ parse failed");
                eprintln!("{d}");
            }
            Outcome::Parsed(t, d) => {
                if !d.is_empty() {
                    print_human(&d);
                }
                if failed(&d, deny_warnings) {
                    eprintln!("[{stamp}] ✗ invalid — last good version kept live");
                } else {
                    if let Some(prev) = last_good.as_ref() {
                        for c in diff(prev, &t) {
                            eprintln!("  {c}");
                        }
                    }
                    if let Some(p) = publish {
                        match publish_atomic(&file, p) {
                            Ok(()) => eprintln!("  published → {}", p.display()),
                            Err(e) => eprintln!("  publish failed: {e:#}"),
                        }
                    }
                    eprintln!("[{stamp}] ✓ valid ({} µs)", started.elapsed().as_micros());
                    *last_good = Some(t);
                }
            }
        }
    };
    check(&mut last_good);
    loop {
        let ev = rx.recv()?;
        if !ev.paths.iter().any(|p| p.file_name() == file.file_name()) {
            continue;
        }
        // Debounce: swallow the burst of events an editor save produces.
        let deadline = Instant::now() + Duration::from_millis(debounce_ms);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if rx.recv_timeout(left).is_err() {
                break;
            }
        }
        if file.exists() {
            check(&mut last_good);
        }
    }
}

/// HH:MM:SS (UTC) without pulling in a date crate.
fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!(
        "{:02}:{:02}:{:02}",
        (secs / 3600) % 24,
        (secs / 60) % 60,
        secs % 60
    )
}
