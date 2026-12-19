use anyhow::{Context, Result};
use clap::Parser;
use gdt_qa::common::{finish, read_text, write_text};
use gdt_qa::crash_dedup::{self, DedupConfig};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

/// Cluster crash reports by normalized stack-trace similarity and flag new signatures.
///
/// Input: JSON array of {"id", "message", "stack": [frames...]}.
/// Exit 1 when a baseline is given and new crash signatures appear.
#[derive(Parser)]
#[command(name = "qa-crash-dedup", version)]
struct Cli {
    /// Crash reports JSON file.
    input: PathBuf,
    /// Baseline file: JSON array of known signatures.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Write all current signatures to this file as a new baseline.
    #[arg(long)]
    write_baseline: Option<PathBuf>,
    /// Similarity threshold in [0,1] for linking two reports.
    #[arg(long, default_value_t = 0.7)]
    threshold: f64,
    /// Number of normalized top frames to compare.
    #[arg(long, default_value_t = 8)]
    top_frames: usize,
    /// Weight of Jaccard similarity vs. edit-distance similarity.
    #[arg(long, default_value_t = 0.4)]
    jaccard_weight: f64,
    /// How many clusters to print.
    #[arg(long, default_value_t = 10)]
    top: usize,
    #[arg(long)]
    json: bool,
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    if !(0.0..=1.0).contains(&cli.threshold) || !(0.0..=1.0).contains(&cli.jaccard_weight) {
        anyhow::bail!("--threshold and --jaccard-weight must be in [0,1]");
    }
    let reports = crash_dedup::parse_reports(&read_text(&cli.input)?)?;
    let baseline: BTreeSet<String> = match &cli.baseline {
        Some(p) => serde_json::from_str(&read_text(p)?)
            .context("baseline must be a JSON array of strings")?,
        None => BTreeSet::new(),
    };
    let cfg = DedupConfig {
        threshold: cli.threshold,
        top_frames: cli.top_frames,
        jaccard_weight: cli.jaccard_weight,
    };
    let rep = crash_dedup::dedup(&reports, &cfg, &baseline);
    if let Some(p) = &cli.write_baseline {
        let sigs: Vec<&String> = rep.clusters.iter().map(|c| &c.signature).collect();
        write_text(p, &serde_json::to_string_pretty(&sigs)?)?;
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!("{} reports -> {} clusters", rep.reports, rep.clusters.len());
        for c in rep.clusters.iter().take(cli.top) {
            let tag = if cli.baseline.is_some() && c.is_new {
                " NEW"
            } else {
                ""
            };
            println!(
                "{:>4}x {}{tag}  {}",
                c.count,
                c.signature,
                c.top_frames.join(" <- ")
            );
        }
        if cli.baseline.is_some() {
            println!("{} new signature(s) vs baseline", rep.new_signatures.len());
        }
    }
    Ok(rep.new_signatures.is_empty())
}

fn main() -> ExitCode {
    finish(run())
}
