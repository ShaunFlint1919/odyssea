//! `asset-packer` CLI.
//!
//! Exit codes: 0 = all assets packed, 1 = some assets failed, 2 = usage/IO error.

use anyhow::{Context, Result};
use asset_packer::{human_bytes, pack, pct_change, Config, Status};
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "asset-packer",
    version,
    about = "Batch-optimize textures/meshes/props into runtime bundles"
)]
struct Cli {
    /// TOML config (CLI flags override it).
    #[arg(short, long)]
    config: Option<PathBuf>,
    #[arg(long)]
    input: Option<PathBuf>,
    #[arg(long)]
    output: Option<PathBuf>,
    /// Bundle (.rcpak) path; overrides config.
    #[arg(long)]
    bundle: Option<PathBuf>,
    #[arg(long)]
    no_bundle: bool,
    /// Worker threads (0 = all cores).
    #[arg(short, long)]
    jobs: Option<usize>,
    /// Reprocess everything, ignoring the manifest.
    #[arg(long)]
    force: bool,
    /// Process but don't write outputs/manifest.
    #[arg(long)]
    dry_run: bool,
    /// Write the full report as JSON here.
    #[arg(long)]
    report_json: Option<PathBuf>,
    /// Override texture max size.
    #[arg(long)]
    max_texture_size: Option<u32>,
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
    let mut cfg = match &cli.config {
        Some(p) => {
            let text =
                std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
            toml::from_str::<Config>(&text).with_context(|| format!("parsing {}", p.display()))?
        }
        None => Config::default(),
    };
    if let Some(v) = cli.input {
        cfg.input = v;
    }
    if let Some(v) = cli.output {
        cfg.output = v;
    }
    if let Some(v) = cli.bundle {
        cfg.bundle = Some(v);
    }
    if cli.no_bundle {
        cfg.bundle = None;
    }
    if let Some(j) = cli.jobs {
        cfg.jobs = j;
    }
    if let Some(m) = cli.max_texture_size {
        cfg.texture.max_size = m;
    }
    anyhow::ensure!(
        cfg.input.is_dir(),
        "input directory {} does not exist",
        cfg.input.display()
    );

    let report = pack(&cfg, cli.force, cli.dry_run)?;

    for r in &report.results {
        if let Status::Failed(msg) = &r.status {
            eprintln!("FAILED {}: {msg}", r.path);
        }
    }
    println!(
        "{:<8} {:>5} {:>5} {:>5} {:>4} {:>11} {:>11} {:>8} {:>11} {:>11} {:>8}",
        "kind",
        "files",
        "built",
        "skip",
        "fail",
        "src",
        "out",
        "Δsize",
        "mem before",
        "mem after",
        "Δmem"
    );
    let mut total = asset_packer::KindTotals::default();
    for (kind, t) in report.totals() {
        println!(
            "{:<8} {:>5} {:>5} {:>5} {:>4} {:>11} {:>11} {:>8} {:>11} {:>11} {:>8}",
            format!("{kind:?}").to_lowercase(),
            t.files,
            t.processed,
            t.skipped,
            t.failed,
            human_bytes(t.stats.source_bytes),
            human_bytes(t.stats.output_bytes),
            pct_change(t.stats.source_bytes, t.stats.output_bytes),
            human_bytes(t.stats.mem_before),
            human_bytes(t.stats.mem_after),
            pct_change(t.stats.mem_before, t.stats.mem_after),
        );
        total.files += t.files;
        total.processed += t.processed;
        total.skipped += t.skipped;
        total.failed += t.failed;
        total.stats.source_bytes += t.stats.source_bytes;
        total.stats.output_bytes += t.stats.output_bytes;
        total.stats.mem_before += t.stats.mem_before;
        total.stats.mem_after += t.stats.mem_after;
    }
    println!(
        "{:<8} {:>5} {:>5} {:>5} {:>4} {:>11} {:>11} {:>8} {:>11} {:>11} {:>8}",
        "TOTAL",
        total.files,
        total.processed,
        total.skipped,
        total.failed,
        human_bytes(total.stats.source_bytes),
        human_bytes(total.stats.output_bytes),
        pct_change(total.stats.source_bytes, total.stats.output_bytes),
        human_bytes(total.stats.mem_before),
        human_bytes(total.stats.mem_after),
        pct_change(total.stats.mem_before, total.stats.mem_after),
    );
    if !report.removed.is_empty() {
        println!(
            "removed {} stale output(s): {}",
            report.removed.len(),
            report.removed.join(", ")
        );
    }
    if let Some((p, size)) = &report.bundle {
        println!("bundle {} ({})", p.display(), human_bytes(*size));
    }
    println!(
        "done in {} ms{}",
        report.elapsed_ms,
        if cli.dry_run { " (dry run)" } else { "" }
    );
    if let Some(p) = cli.report_json {
        asset_packer::write_atomic(&p, serde_json::to_string_pretty(&report)?.as_bytes())?;
    }
    Ok(report.failures() == 0)
}
