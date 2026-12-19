//! pcg-names: Markov-chain name generator with novelty and blocklist filters.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_procgen::cli::{emit, exit_with, Outcome};
use gdt_procgen::markov::{generate, MarkovModel, NameOptions};
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate novel names from a training corpus with an order-n character Markov chain.
///
/// Exit codes: 0 all names generated, 1 could not generate --count names within
/// --max-attempts under the filters, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-names", version)]
struct Args {
    /// Corpus file: one word per line (`#` comments allowed).
    corpus: PathBuf,
    /// Markov order (context length, 1..=8).
    #[arg(short, long, default_value_t = 3)]
    order: usize,
    /// Number of names to generate.
    #[arg(short = 'n', long, default_value_t = 20)]
    count: usize,
    /// RNG seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 4)]
    min_len: usize,
    #[arg(long, default_value_t = 10)]
    max_len: usize,
    /// Give up after this many sampled candidates.
    #[arg(long, default_value_t = 20_000)]
    max_attempts: usize,
    /// Allow outputs that already exist in the corpus.
    #[arg(long)]
    allow_corpus: bool,
    /// Reject outputs closer than this normalised edit distance to any corpus word (0..1).
    #[arg(long, default_value_t = 0.0)]
    min_distance: f64,
    /// Blocklist file: words/substrings to reject (one per line).
    #[arg(long)]
    blocklist: Option<PathBuf>,
    /// Emit a JSON report instead of plain lines.
    #[arg(long)]
    json: bool,
    /// Write output here instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn run(a: Args) -> Result<Outcome> {
    let text = std::fs::read_to_string(&a.corpus)
        .with_context(|| format!("reading corpus {}", a.corpus.display()))?;
    let model = MarkovModel::train(text.lines(), a.order)?;
    let blocklist = match &a.blocklist {
        Some(p) => std::fs::read_to_string(p)
            .with_context(|| format!("reading blocklist {}", p.display()))?
            .lines()
            .map(|l| l.trim().to_lowercase())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect(),
        None => Vec::new(),
    };
    if a.min_len > a.max_len {
        anyhow::bail!("--min-len must be <= --max-len");
    }
    let opts = NameOptions {
        count: a.count,
        min_len: a.min_len,
        max_len: a.max_len,
        max_attempts: a.max_attempts,
        novel: !a.allow_corpus,
        min_distance: a.min_distance,
        blocklist,
    };
    let rep = generate(&model, &opts, a.seed);
    let out = if a.json {
        let v = serde_json::json!({
            "tool": "pcg-names",
            "seed": a.seed,
            "order": a.order,
            "corpus_words": model.corpus_len(),
            "contexts_per_order": model.context_counts(),
            "requested": a.count,
            "report": rep,
        });
        serde_json::to_string_pretty(&v)? + "\n"
    } else {
        rep.names.iter().map(|n| format!("{n}\n")).collect()
    };
    emit(a.out.as_deref(), &out)?;
    if !rep.complete {
        eprintln!(
            "pcg-names: only {} of {} names after {} attempts",
            rep.names.len(),
            a.count,
            rep.attempts
        );
    }
    Ok(Outcome::from_ok(rep.complete))
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
