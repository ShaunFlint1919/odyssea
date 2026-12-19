//! com-filter-eval: evaluate a chat-filter config against a labeled corpus.
//! Reports precision / recall / F1 per category and per obfuscation style,
//! false-positive examples, and a regression check against a baseline config.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_community::chatgen::{generate, ChatMsg, GenOptions};
use gdt_community::filter::{Action, Filter, FilterConfig};
use gdt_community::io::{emit, exit_with, read_jsonl, read_toml, to_json_pretty};
use gdt_community::stats::{prf, ratio};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-filter-eval",
    version,
    about = "Precision/recall/F1 of a filter config on a labeled corpus, with baseline regression check"
)]
struct Cli {
    /// Candidate filter config (TOML).
    #[arg(long)]
    config: PathBuf,
    /// Labeled corpus (JSONL from `com-chat-filter gen`). Omit to generate one.
    #[arg(long)]
    corpus: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Size of the generated corpus when --corpus is omitted.
    #[arg(long, default_value_t = 5000)]
    n: usize,
    /// Baseline config to compare against (regression check).
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Minimum overall (toxic vs clean) F1.
    #[arg(long, default_value_t = 0.75)]
    min_f1: f64,
    /// Maximum false-positive rate on clean messages.
    #[arg(long, default_value_t = 0.01)]
    max_fpr: f64,
    /// Allowed per-category F1 drop vs the baseline.
    #[arg(long, default_value_t = 0.01)]
    tolerance: f64,
    /// Number of false-positive / false-negative examples to show.
    #[arg(long, default_value_t = 5)]
    examples: usize,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
struct Prf {
    tp: usize,
    fp: usize,
    fn_: usize,
    precision: f64,
    recall: f64,
    f1: f64,
}

impl Prf {
    fn finish(&mut self) {
        let (p, r, f) = prf(self.tp, self.fp, self.fn_);
        self.precision = p;
        self.recall = r;
        self.f1 = f;
    }
}

#[derive(Debug, Serialize, Default)]
struct Eval {
    messages: usize,
    overall: Prf,
    false_positive_rate: f64,
    per_category: BTreeMap<String, Prf>,
    recall_by_obfuscation: BTreeMap<String, f64>,
    false_positives: Vec<String>,
    false_negatives: Vec<String>,
    #[serde(skip)]
    flagged_ids: BTreeSet<u64>,
}

/// Evaluates `filter` on `corpus`.
fn evaluate(filter: &Filter, corpus: &[ChatMsg], examples: usize) -> Eval {
    let mut e = Eval {
        messages: corpus.len(),
        ..Default::default()
    };
    let mut clean = 0usize;
    let mut obf: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let cats: BTreeSet<String> = corpus
        .iter()
        .filter(|m| m.label != "clean" && m.label != "spam")
        .map(|m| m.label.clone())
        .collect();
    for c in &cats {
        e.per_category.insert(c.clone(), Prf::default());
    }
    for m in corpus.iter().filter(|m| m.label != "spam") {
        let v = filter.check(&m.text);
        let pred: BTreeSet<String> = v
            .hits
            .iter()
            .filter(|h| h.action >= Action::Flag)
            .map(|h| h.category.clone())
            .collect();
        let toxic = m.label != "clean";
        let flagged = !pred.is_empty();
        if flagged {
            e.flagged_ids.insert(m.id);
        }
        match (toxic, flagged) {
            (true, true) => e.overall.tp += 1,
            (false, true) => {
                e.overall.fp += 1;
                if e.false_positives.len() < examples {
                    e.false_positives.push(m.text.clone());
                }
            }
            (true, false) => {
                e.overall.fn_ += 1;
                if e.false_negatives.len() < examples {
                    e.false_negatives
                        .push(format!("[{}] {}", m.obfuscation, m.text));
                }
            }
            (false, false) => {}
        }
        if !toxic {
            clean += 1;
        } else {
            let o = obf.entry(m.obfuscation.clone()).or_default();
            o.1 += 1;
            if flagged {
                o.0 += 1;
            }
        }
        for (c, p) in e.per_category.iter_mut() {
            let truth = &m.label == c;
            let hit = pred.contains(c);
            match (truth, hit) {
                (true, true) => p.tp += 1,
                (false, true) => p.fp += 1,
                (true, false) => p.fn_ += 1,
                _ => {}
            }
        }
    }
    e.overall.finish();
    for p in e.per_category.values_mut() {
        p.finish();
    }
    e.false_positive_rate = ratio(e.overall.fp as f64, clean as f64);
    e.recall_by_obfuscation = obf
        .into_iter()
        .map(|(k, (h, n))| (k, ratio(h as f64, n as f64)))
        .collect();
    e
}

#[derive(Serialize)]
struct Regression {
    category: String,
    baseline_f1: f64,
    candidate_f1: f64,
}

#[derive(Serialize)]
struct Report {
    candidate: Eval,
    baseline: Option<Eval>,
    regressions: Vec<Regression>,
    no_longer_flagged: usize,
    newly_flagged: usize,
    failures: Vec<String>,
    ok: bool,
}

fn compare(cand: &Eval, base: &Eval, tol: f64) -> Vec<Regression> {
    let mut out = Vec::new();
    for (c, bp) in &base.per_category {
        let cf = cand.per_category.get(c).map(|p| p.f1).unwrap_or(0.0);
        if cf + tol < bp.f1 {
            out.push(Regression {
                category: c.clone(),
                baseline_f1: bp.f1,
                candidate_f1: cf,
            });
        }
    }
    out
}

fn run(cli: Cli) -> Result<bool> {
    let corpus: Vec<ChatMsg> = match &cli.corpus {
        Some(p) => read_jsonl(p)?,
        None => generate(
            &GenOptions {
                n: cli.n,
                ..Default::default()
            },
            cli.seed,
        ),
    };
    let cfg: FilterConfig = read_toml(&cli.config)?;
    let cand = evaluate(&Filter::new(cfg)?, &corpus, cli.examples);
    let base = match &cli.baseline {
        Some(p) => {
            let c: FilterConfig = read_toml(p)?;
            Some(evaluate(&Filter::new(c)?, &corpus, cli.examples))
        }
        None => None,
    };
    let mut failures = Vec::new();
    if cand.overall.f1 < cli.min_f1 {
        failures.push(format!(
            "overall F1 {:.3} < {:.3}",
            cand.overall.f1, cli.min_f1
        ));
    }
    if cand.false_positive_rate > cli.max_fpr {
        failures.push(format!(
            "false-positive rate {:.4} > {:.4}",
            cand.false_positive_rate, cli.max_fpr
        ));
    }
    let (regressions, no_longer_flagged, newly_flagged) = match &base {
        Some(b) => {
            let r = compare(&cand, b, cli.tolerance);
            for x in &r {
                failures.push(format!(
                    "regression in {}: F1 {:.3} -> {:.3}",
                    x.category, x.baseline_f1, x.candidate_f1
                ));
            }
            (
                r,
                b.flagged_ids.difference(&cand.flagged_ids).count(),
                cand.flagged_ids.difference(&b.flagged_ids).count(),
            )
        }
        None => (Vec::new(), 0, 0),
    };
    let ok = failures.is_empty();
    let rep = Report {
        candidate: cand,
        baseline: base,
        regressions,
        no_longer_flagged,
        newly_flagged,
        failures,
        ok,
    };
    let text = if cli.json {
        to_json_pretty(&rep)
    } else {
        render(&rep)
    };
    emit(cli.out.as_deref(), &text)?;
    Ok(ok)
}

fn render(r: &Report) -> String {
    let c = &r.candidate;
    let mut s = format!(
        "corpus: {} messages\noverall  P={:.3} R={:.3} F1={:.3}  FPR={:.4}\n",
        c.messages, c.overall.precision, c.overall.recall, c.overall.f1, c.false_positive_rate
    );
    s.push_str("category        P      R      F1\n");
    for (k, p) in &c.per_category {
        s.push_str(&format!(
            "  {k:<12} {:.3}  {:.3}  {:.3}\n",
            p.precision, p.recall, p.f1
        ));
    }
    s.push_str("recall by obfuscation:\n");
    for (k, v) in &c.recall_by_obfuscation {
        s.push_str(&format!("  {k:<10} {v:.3}\n"));
    }
    for fp in &c.false_positives {
        s.push_str(&format!("  FP: {fp}\n"));
    }
    for f in &c.false_negatives {
        s.push_str(&format!("  FN: {f}\n"));
    }
    if let Some(b) = &r.baseline {
        s.push_str(&format!(
            "baseline overall F1={:.3}; newly flagged {}, no longer flagged {}\n",
            b.overall.f1, r.newly_flagged, r.no_longer_flagged
        ));
    }
    for f in &r.failures {
        s.push_str(&format!("FAIL: {f}\n"));
    }
    s.push_str(if r.ok { "PASS" } else { "FAIL" });
    s
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-filter-eval failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(terms: &[(&str, &str)]) -> Filter {
        Filter::new(FilterConfig {
            terms: terms
                .iter()
                .map(|(t, c)| gdt_community::filter::TermCfg {
                    term: t.to_string(),
                    category: c.to_string(),
                    severity: gdt_community::filter::Severity::Medium,
                    whole_word: false,
                })
                .collect(),
            ..Default::default()
        })
        .unwrap()
    }

    fn msg(id: u64, text: &str, label: &str) -> ChatMsg {
        ChatMsg {
            id,
            t: 0.0,
            player: "p".into(),
            account_age_days: 1.0,
            text: text.into(),
            label: label.into(),
            obfuscation: if label == "clean" {
                String::new()
            } else {
                "plain".into()
            },
        }
    }

    #[test]
    fn counts_tp_fp_fn() {
        let corpus = vec![
            msg(1, "you meanie", "harassment"),
            msg(2, "you dumbo", "harassment"),
            msg(3, "i love scampi", "clean"),
            msg(4, "hello", "clean"),
        ];
        let e = evaluate(
            &cfg(&[("meanie", "harassment"), ("scam", "fraud")]),
            &corpus,
            5,
        );
        assert_eq!((e.overall.tp, e.overall.fp, e.overall.fn_), (1, 1, 1));
        assert_eq!(e.per_category["harassment"].recall, 0.5);
        assert_eq!(e.false_positives, vec!["i love scampi".to_string()]);
    }

    #[test]
    fn detects_regression() {
        let corpus = vec![msg(1, "you meanie", "harassment"), msg(2, "hi", "clean")];
        let good = evaluate(&cfg(&[("meanie", "harassment")]), &corpus, 0);
        let bad = evaluate(&cfg(&[("zzz", "harassment")]), &corpus, 0);
        assert_eq!(compare(&bad, &good, 0.01).len(), 1);
        assert!(compare(&good, &bad, 0.01).is_empty());
    }
}
