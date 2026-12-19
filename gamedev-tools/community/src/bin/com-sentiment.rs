//! com-sentiment: lexicon-based sentiment trends over player feedback.
//!
//! Scores each review with an original lexicon plus negation windows,
//! intensifiers / diminishers and "but" clause weighting, assigns topics by
//! keyword, builds daily per-topic series and detects negative spikes against
//! an exponentially weighted baseline, attributing each spike to the most
//! recent patch.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{
    emit, exit_with, read_json, read_jsonl, read_text, read_toml, to_json_pretty, to_jsonl,
    write_text,
};
use gdt_community::rng::Rng;
use gdt_community::text::tokens;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-sentiment",
    version,
    about = "Lexicon sentiment with negation, per-topic trends and post-patch spike detection"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Score a single text.
    Score {
        #[arg(long)]
        lexicon: PathBuf,
        text: String,
    },
    /// Daily per-topic trends and negative spike detection.
    Trends {
        #[arg(long)]
        lexicon: PathBuf,
        #[arg(long)]
        topics: PathBuf,
        #[arg(long)]
        feedback: PathBuf,
        #[arg(long)]
        patches: Option<PathBuf>,
        /// z-score at or below which a day is a negative spike.
        #[arg(long, default_value_t = 3.0)]
        z: f64,
        /// EWMA smoothing factor for the baseline.
        #[arg(long, default_value_t = 0.2)]
        alpha: f64,
        /// Minimum reviews per day/topic to test.
        #[arg(long, default_value_t = 8)]
        min_count: usize,
        /// Fail when more spikes than this are found.
        #[arg(long, default_value_t = 0)]
        max_spikes: usize,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate seeded synthetic feedback (optionally with a bad patch).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 40)]
        days: usize,
        #[arg(long, default_value_t = 30)]
        per_day: usize,
        /// Day of a patch that breaks matchmaking (omit for a healthy log).
        #[arg(long)]
        bad_patch_day: Option<usize>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Feedback {
    day: u32,
    text: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Patch {
    day: u32,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Topics {
    topics: BTreeMap<String, Vec<String>>,
}

const NEGATORS: &[&str] = &[
    "not", "no", "never", "dont", "doesnt", "isnt", "wasnt", "cant", "wont", "aint", "hardly",
    "nothing",
];
const INTENSIFIERS: &[&str] = &["very", "really", "so", "super", "extremely", "totally"];
const DIMINISHERS: &[&str] = &["slightly", "kinda", "somewhat", "bit"];

struct Scorer {
    lex: HashMap<String, f64>,
}

impl Scorer {
    fn parse(text: &str) -> Result<Self> {
        let mut lex = HashMap::new();
        for (i, line) in text.lines().enumerate() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let (w, s) = l
                .split_once('\t')
                .with_context(|| format!("lexicon line {}: expected word<TAB>score", i + 1))?;
            let v: f64 = s
                .trim()
                .parse()
                .with_context(|| format!("lexicon line {}: bad score", i + 1))?;
            lex.insert(w.trim().to_lowercase(), v);
        }
        Ok(Scorer { lex })
    }

    /// Normalized compound score in (-1, 1).
    fn score(&self, text: &str) -> f64 {
        let toks = tokens(text);
        let mut parts: Vec<f64> = Vec::new(); // per-token contributions
        let mut but_at: Option<usize> = None;
        let mut negate_left = 0usize;
        let mut mult = 1.0;
        for t in &toks {
            let t = t.as_str();
            if t == "but" {
                but_at = Some(parts.len());
                continue;
            }
            if NEGATORS.contains(&t) {
                negate_left = 3;
                continue;
            }
            if INTENSIFIERS.contains(&t) {
                mult *= 1.5;
                continue;
            }
            if DIMINISHERS.contains(&t) {
                mult *= 0.5;
                continue;
            }
            if let Some(&v) = self.lex.get(t) {
                let mut s = v * mult;
                if negate_left > 0 {
                    s *= -0.75;
                }
                parts.push(s);
                mult = 1.0;
            }
            negate_left = negate_left.saturating_sub(1);
        }
        if let Some(b) = but_at {
            for (i, p) in parts.iter_mut().enumerate() {
                *p *= if i < b { 0.5 } else { 1.5 };
            }
        }
        let sum: f64 = parts.iter().sum();
        sum / (sum * sum + 15.0).sqrt()
    }
}

#[derive(Debug, Serialize)]
struct Spike {
    topic: String,
    day: u32,
    mean: f64,
    baseline: f64,
    z: f64,
    count: usize,
    patch: Option<String>,
}

/// EWMA baseline spike detection over a (day → values) series.
fn detect(
    series: &BTreeMap<u32, Vec<f64>>,
    alpha: f64,
    zt: f64,
    min_count: usize,
) -> Vec<(u32, f64, f64, f64, usize)> {
    let mut out = Vec::new();
    let mut mu: Option<f64> = None;
    let mut var = 0.0f64; // EW variance of daily means (between days)
    let mut within: Option<f64> = None; // EW pooled per-review variance
    let mut seen = 0usize;
    for (&day, xs) in series {
        if xs.len() < min_count {
            continue;
        }
        let m = xs.iter().sum::<f64>() / xs.len() as f64;
        let wv = xs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (xs.len() - 1).max(1) as f64;
        if let Some(b) = mu {
            // Standard error of this day's mean under the pooled spread, so
            // thin days need a bigger deviation to count.
            let se = (within.unwrap_or(wv) / xs.len() as f64).sqrt();
            let sd = var.sqrt().max(se).max(0.05);
            let z = (m - b) / sd;
            if seen >= 3 && z <= -zt {
                out.push((day, m, b, z, xs.len()));
                // Do not let the spike itself become the new normal at once.
                continue;
            }
            let d = m - b;
            mu = Some(b + alpha * d);
            var = (1.0 - alpha) * (var + alpha * d * d);
            within = Some(within.map_or(wv, |w| w + alpha * (wv - w)));
        } else {
            mu = Some(m);
            within = Some(wv);
        }
        seen += 1;
    }
    out
}

fn gen(seed: u64, days: usize, per_day: usize, bad: Option<usize>) -> Vec<Feedback> {
    let mut r = Rng::new(seed);
    let pos = [
        "love the new {t} changes",
        "{t} feels smooth and fair",
        "great {t} this season",
        "really enjoying the {t}",
        "the {t} is not bad at all",
    ];
    let neg = [
        "{t} is kinda annoying",
        "not a fan of the {t}",
        "{t} feels slow today",
    ];
    let broken = [
        "matchmaking queue is broken and unfair",
        "ranked queue takes forever, terrible",
        "worst matchmaking ever, teammates rigged",
        "queue is unplayable since the patch",
    ];
    let subjects = [
        "matchmaking",
        "map",
        "shop prices",
        "fps",
        "balance",
        "event",
        "queue",
        "season",
    ];
    let mut v = Vec::new();
    for d in 0..days {
        for _ in 0..per_day {
            let after_bad = bad.is_some_and(|b| d >= b && d < b + 3);
            let text = if after_bad && r.chance(0.6) {
                r.pick(&broken).to_string()
            } else {
                let tpl = if r.chance(0.7) {
                    *r.pick(&pos)
                } else {
                    *r.pick(&neg)
                };
                tpl.replace("{t}", r.pick(&subjects))
            };
            v.push(Feedback {
                day: d as u32,
                text,
            });
        }
    }
    v
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Score { lexicon, text } => {
            let s = Scorer::parse(&read_text(&lexicon)?)?;
            println!("{:.4}", s.score(&text));
            Ok(true)
        }
        Cmd::Gen {
            seed,
            days,
            per_day,
            bad_patch_day,
            out,
        } => {
            let v = gen(seed, days, per_day, bad_patch_day);
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&v))?;
                    eprintln!("wrote {} reviews to {}", v.len(), p.display());
                }
                None => print!("{}", to_jsonl(&v)),
            }
            Ok(true)
        }
        Cmd::Trends {
            lexicon,
            topics,
            feedback,
            patches,
            z,
            alpha,
            min_count,
            max_spikes,
            json,
            out,
        } => {
            let scorer = Scorer::parse(&read_text(&lexicon)?)?;
            let topics: Topics = read_toml(&topics)?;
            let fb: Vec<Feedback> = read_jsonl(&feedback)?;
            let patches: Vec<Patch> = match patches {
                Some(p) => read_json(&p)?,
                None => Vec::new(),
            };
            let mut series: BTreeMap<String, BTreeMap<u32, Vec<f64>>> = BTreeMap::new();
            for f in &fb {
                let s = scorer.score(&f.text);
                let toks = tokens(&f.text);
                series
                    .entry("all".into())
                    .or_default()
                    .entry(f.day)
                    .or_default()
                    .push(s);
                let mut any = false;
                for (name, kws) in &topics.topics {
                    if toks.iter().any(|t| kws.contains(t)) {
                        series
                            .entry(name.clone())
                            .or_default()
                            .entry(f.day)
                            .or_default()
                            .push(s);
                        any = true;
                    }
                }
                if !any {
                    series
                        .entry("general".into())
                        .or_default()
                        .entry(f.day)
                        .or_default()
                        .push(s);
                }
            }
            let mut spikes = Vec::new();
            for (topic, ser) in &series {
                for (day, mean, base, zz, count) in detect(ser, alpha, z, min_count) {
                    let patch = patches
                        .iter()
                        .filter(|p| p.day <= day && day - p.day <= 3)
                        .max_by_key(|p| p.day)
                        .map(|p| p.name.clone());
                    spikes.push(Spike {
                        topic: topic.clone(),
                        day,
                        mean,
                        baseline: base,
                        z: zz,
                        count,
                        patch,
                    });
                }
            }
            let summary: BTreeMap<&String, (usize, f64)> = series
                .iter()
                .map(|(k, s)| {
                    let all: Vec<f64> = s.values().flatten().copied().collect();
                    (
                        k,
                        (all.len(), all.iter().sum::<f64>() / all.len().max(1) as f64),
                    )
                })
                .collect();
            let ok = spikes.len() <= max_spikes;
            let text = if json {
                to_json_pretty(
                    &serde_json::json!({"reviews": fb.len(), "topics": summary, "spikes": spikes, "ok": ok}),
                )
            } else {
                let mut s = format!("{} reviews\ntopic         n     mean\n", fb.len());
                for (k, (n, m)) in &summary {
                    s.push_str(&format!("  {k:<12} {n:<5} {m:+.3}\n"));
                }
                for sp in &spikes {
                    s.push_str(&format!(
                        "SPIKE {} day {}: mean {:+.3} vs baseline {:+.3} (z {:.1}, n {}){}\n",
                        sp.topic,
                        sp.day,
                        sp.mean,
                        sp.baseline,
                        sp.z,
                        sp.count,
                        sp.patch
                            .as_ref()
                            .map(|p| format!(" after patch {p}"))
                            .unwrap_or_default()
                    ));
                }
                s.push_str(&format!(
                    "{} spike(s) -> {}",
                    spikes.len(),
                    if ok { "PASS" } else { "FAIL" }
                ));
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(ok)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-sentiment failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scorer() -> Scorer {
        Scorer::parse("good\t2\nbad\t-2\nlove\t3\nbroken\t-3\n").unwrap()
    }

    #[test]
    fn negation_intensity_and_but() {
        let s = scorer();
        assert!(s.score("this is good") > 0.0);
        assert!(s.score("this is not good") < 0.0);
        assert!(s.score("really good") > s.score("good"));
        assert!(s.score("kinda good") < s.score("good"));
        // the clause after "but" dominates
        assert!(s.score("i love the maps but the queue is broken") < 0.0);
        assert_eq!(s.score("neutral words only"), 0.0);
        assert!(Scorer::parse("oops").is_err());
    }

    #[test]
    fn detects_post_patch_spike_only() {
        let lex = Scorer::parse(
            &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/lexicon.tsv"))
                .unwrap(),
        )
        .unwrap();
        let score_all = |fb: &[Feedback]| {
            let mut ser: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
            for f in fb {
                ser.entry(f.day).or_default().push(lex.score(&f.text));
            }
            ser
        };
        assert!(detect(&score_all(&gen(1, 30, 30, None)), 0.2, 3.0, 5).is_empty());
        let spikes = detect(&score_all(&gen(1, 30, 30, Some(15))), 0.2, 3.0, 5);
        assert!(!spikes.is_empty() && spikes[0].0 == 15, "{spikes:?}");
    }
}
