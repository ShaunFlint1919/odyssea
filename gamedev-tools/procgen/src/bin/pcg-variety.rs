//! pcg-variety: measures the diversity of any generator's output.

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use gdt_procgen::cli::{exit_with, Outcome};
use gdt_procgen::variety::{analyze, canonical, failures, Thresholds};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    /// JSONL if every non-empty line parses as JSON, else plain lines.
    Auto,
    Lines,
    Jsonl,
    /// A single JSON document; use --pointer to select the array.
    Json,
}

/// Analyse generator output (file, stdin `-`, or a command via --exec) for
/// diversity: unique ratio, entropy, pairwise edit distance, near-duplicates,
/// mode collapse and per-field uniqueness. Fails below thresholds.
///
/// Exit codes: 0 diverse enough, 1 a threshold failed, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-variety", version)]
struct Args {
    /// Input file (`-` for stdin). Omit when using --exec.
    input: Option<PathBuf>,
    /// Run a command (whitespace-split, no shell) and analyse its stdout.
    #[arg(long)]
    exec: Option<String>,
    #[arg(long, value_enum, default_value_t = Format::Auto)]
    format: Format,
    /// JSON pointer to an array inside a --format json document (e.g. /items).
    #[arg(long, default_value = "")]
    pointer: String,
    /// Dot path of the field to compare (e.g. `text` or `stats.damage`); default: whole record.
    #[arg(long)]
    field: Option<String>,
    #[arg(long, default_value_t = 0.9)]
    min_unique: f64,
    #[arg(long, default_value_t = 0.8)]
    min_entropy: f64,
    #[arg(long, default_value_t = 0.2)]
    min_distance: f64,
    #[arg(long, default_value_t = 0.25)]
    max_mode: f64,
    #[arg(long, default_value_t = 0.25)]
    max_near_dup: f64,
    /// Pairs counted as near-duplicates below this normalised distance.
    #[arg(long, default_value_t = 0.15)]
    near: f64,
    #[arg(long, default_value_t = 5000)]
    pairs: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn read_input(a: &Args) -> Result<String> {
    if let Some(cmd) = &a.exec {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().context("--exec is empty")?;
        let out = std::process::Command::new(prog)
            .args(parts)
            .output()
            .with_context(|| format!("running {prog}"))?;
        anyhow::ensure!(
            out.status.code().is_some_and(|c| c <= 1),
            "command failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    match a.input.as_deref() {
        Some(p) if p.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
            Ok(s)
        }
        Some(p) => std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display())),
        None => anyhow::bail!("give an input file or --exec"),
    }
}

fn pick<'a>(v: &'a serde_json::Value, field: &Option<String>) -> Option<&'a serde_json::Value> {
    match field {
        None => Some(v),
        Some(f) => f.split('.').try_fold(v, |cur, k| cur.get(k)),
    }
}

fn run(a: Args) -> Result<Outcome> {
    let text = read_input(&a)?;
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let records: Vec<serde_json::Value> = match a.format {
        Format::Lines => vec![],
        Format::Jsonl => lines
            .iter()
            .enumerate()
            .map(|(i, l)| serde_json::from_str(l).with_context(|| format!("line {}", i + 1)))
            .collect::<Result<_>>()?,
        Format::Json => {
            let doc: serde_json::Value =
                serde_json::from_str(&text).context("parsing JSON document")?;
            doc.pointer(&a.pointer)
                .and_then(|v| v.as_array())
                .cloned()
                .with_context(|| format!("pointer {:?} is not an array", a.pointer))?
        }
        Format::Auto => {
            let parsed: Option<Vec<serde_json::Value>> =
                lines.iter().map(|l| serde_json::from_str(l).ok()).collect();
            parsed
                .filter(|p| p.iter().all(|v| v.is_object() || v.is_string()))
                .unwrap_or_default()
        }
    };
    let (samples, recs): (Vec<String>, Vec<serde_json::Value>) = if records.is_empty() {
        (lines.iter().map(|s| s.to_string()).collect(), vec![])
    } else {
        let s = records
            .iter()
            .map(|r| pick(r, &a.field).map(canonical).unwrap_or_default())
            .collect();
        (s, records)
    };
    let rep = analyze(&samples, &recs, a.pairs, a.near, a.seed);
    let t = Thresholds {
        min_unique: a.min_unique,
        min_entropy: a.min_entropy,
        min_distance: a.min_distance,
        max_mode: a.max_mode,
        max_near_dup: a.max_near_dup,
    };
    let f = failures(&rep, &t);
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"tool": "pcg-variety", "ok": f.is_empty(), "failures": f, "report": rep})
            )?
        );
    } else {
        println!(
            "samples {} unique {} ({:.1}%) entropy {:.2} bits (norm {:.3}) mode {:.1}%",
            rep.samples,
            rep.unique,
            rep.unique_ratio * 100.0,
            rep.entropy_bits,
            rep.entropy_norm,
            rep.mode_share * 100.0
        );
        println!("pairwise distance {:.3} near-dup {:.1}% ({} pairs) bigram entropy {:.2} bits length {:.1}±{:.1}", rep.mean_pairwise_distance, rep.near_duplicate_ratio * 100.0, rep.pairs_sampled, rep.bigram_entropy_bits, rep.mean_length, rep.length_stddev);
        for (k, v) in &rep.field_unique_ratio {
            println!("field {k}: unique {:.1}%", v * 100.0);
        }
        for x in &f {
            println!("fail: {x}");
        }
        println!("{}", if f.is_empty() { "OK" } else { "FAIL" });
    }
    Ok(Outcome::from_ok(f.is_empty()))
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
