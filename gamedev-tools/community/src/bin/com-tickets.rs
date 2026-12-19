//! com-tickets: support ticket triage.
//!
//! Multinomial naive Bayes (Laplace smoothing, unigrams + bigrams) trained on
//! a labeled fixture classifies tickets; a routing table maps categories to
//! queues with urgent-keyword escalation; MinHash + LSH over word shingles
//! clusters duplicate tickets; an SLA report lists first-response breaches.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{emit, exit_with, read_jsonl, to_json_pretty, to_jsonl, write_text};
use gdt_community::rng::Rng;
use gdt_community::text::{jaccard, lsh_candidates, tokens, word_shingles, MinHasher, UnionFind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-tickets",
    version,
    about = "Support ticket triage: naive Bayes classification, routing, duplicate clustering, SLA breaches"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate seeded synthetic labeled tickets.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 300)]
        n: usize,
        /// Fraction of tickets that are re-submissions of an earlier one.
        #[arg(long, default_value_t = 0.1)]
        dup_rate: f64,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Train on one labeled set and evaluate on another.
    Eval {
        #[arg(long)]
        train: PathBuf,
        #[arg(long)]
        test: PathBuf,
        #[arg(long, default_value_t = 0.85)]
        min_accuracy: f64,
        #[arg(long)]
        json: bool,
    },
    /// Classify, route, de-duplicate and report SLA breaches.
    Triage {
        #[arg(long)]
        train: PathBuf,
        #[arg(long)]
        input: PathBuf,
        /// Current time (hours); default: latest timestamp.
        #[arg(long)]
        now: Option<f64>,
        #[arg(long, default_value_t = 24.0)]
        sla_hours: f64,
        #[arg(long, default_value_t = 4.0)]
        urgent_sla_hours: f64,
        #[arg(long, default_value_t = 0.6)]
        dup_threshold: f64,
        #[arg(long, default_value_t = 0)]
        max_breaches: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Ticket {
    id: u64,
    #[serde(default)]
    opened_h: f64,
    #[serde(default)]
    player: String,
    text: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    first_response_h: Option<f64>,
}

const STOP: &[&str] = &[
    "the", "a", "an", "i", "my", "is", "to", "and", "of", "it", "me", "in", "for", "on", "please",
    "pls", "hi", "hello",
];

fn features(text: &str) -> Vec<String> {
    let t: Vec<String> = tokens(text)
        .into_iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect();
    let mut f = t.clone();
    f.extend(t.windows(2).map(|w| format!("{}_{}", w[0], w[1])));
    f
}

/// Multinomial naive Bayes.
#[derive(Debug, Default)]
struct NaiveBayes {
    classes: Vec<String>,
    log_prior: Vec<f64>,
    counts: Vec<HashMap<String, f64>>,
    totals: Vec<f64>,
    vocab: usize,
    alpha: f64,
}

impl NaiveBayes {
    fn train(data: &[Ticket], alpha: f64) -> Self {
        let mut idx: BTreeMap<String, usize> = BTreeMap::new();
        for t in data {
            let n = idx.len();
            idx.entry(t.category.clone()).or_insert(n);
        }
        let k = idx.len();
        let mut nb = NaiveBayes {
            classes: vec![String::new(); k],
            log_prior: vec![0.0; k],
            counts: vec![HashMap::new(); k],
            totals: vec![0.0; k],
            alpha,
            vocab: 0,
        };
        let mut docs = vec![0usize; k];
        let mut vocab: HashMap<String, ()> = HashMap::new();
        for (c, &i) in &idx {
            nb.classes[i] = c.clone();
        }
        for t in data {
            let c = idx[&t.category];
            docs[c] += 1;
            for f in features(&t.text) {
                *nb.counts[c].entry(f.clone()).or_default() += 1.0;
                nb.totals[c] += 1.0;
                vocab.insert(f, ());
            }
        }
        nb.vocab = vocab.len();
        for c in 0..k {
            nb.log_prior[c] = (docs[c] as f64 / data.len().max(1) as f64).ln();
        }
        nb
    }

    /// Returns (class, posterior probability).
    fn predict(&self, text: &str) -> (String, f64) {
        let f = features(text);
        let scores: Vec<f64> = (0..self.classes.len())
            .map(|c| {
                let denom = (self.totals[c] + self.alpha * self.vocab as f64).ln();
                self.log_prior[c]
                    + f.iter()
                        .map(|w| {
                            (self.counts[c].get(w).copied().unwrap_or(0.0) + self.alpha).ln()
                                - denom
                        })
                        .sum::<f64>()
            })
            .collect();
        let best = (0..scores.len())
            .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
            .unwrap_or(0);
        let m = scores[best];
        let z: f64 = scores.iter().map(|s| (s - m).exp()).sum();
        (self.classes.get(best).cloned().unwrap_or_default(), 1.0 / z)
    }
}

const ROUTES: &[(&str, &str, &[&str])] = &[
    (
        "billing",
        "payments",
        &["charged", "twice", "refund", "stolen"],
    ),
    (
        "account",
        "account-recovery",
        &["hacked", "stolen", "locked"],
    ),
    ("bug", "qa-triage", &["crash", "progress", "lost"]),
    ("cheating", "anti-cheat", &["aimbot", "wallhack"]),
    (
        "harassment",
        "trust-safety",
        &["threat", "threatening", "following"],
    ),
    ("question", "player-support", &[]),
];

fn route(category: &str, text: &str) -> (&'static str, bool) {
    let toks = tokens(text);
    for (c, q, urgent) in ROUTES {
        if *c == category {
            return (q, toks.iter().any(|t| urgent.contains(&t.as_str())));
        }
    }
    ("player-support", false)
}

const TEMPLATES: &[(&str, &[&str])] = &[
    (
        "billing",
        &[
            "i was charged twice for the {item}",
            "need a refund for {item} purchase",
            "payment went through but no {item}",
            "my card was billed but {item} missing",
            "wrong price charged for {item} bundle",
        ],
    ),
    (
        "account",
        &[
            "my account was hacked and {item} stolen",
            "cannot log in after password reset",
            "two factor code never arrives",
            "account locked after email change",
            "someone changed my email and password",
        ],
    ),
    (
        "bug",
        &[
            "game crash when opening {item} menu",
            "lost progress after the patch",
            "{item} disappears from inventory after restart",
            "stuck on loading screen in {map}",
            "audio cuts out in {map}",
        ],
    ),
    (
        "cheating",
        &[
            "player using aimbot in {map}",
            "enemy team had wallhack in ranked",
            "speed hacker ruined our match in {map}",
            "suspected cheater teleporting around {map}",
            "someone is botting {item} farms",
        ],
    ),
    (
        "harassment",
        &[
            "player keeps following and insulting me",
            "received threatening messages after the match",
            "group spamming slurs at me in voice",
            "someone is stalking my profile and posts",
            "teammate harassed me all game in {map}",
        ],
    ),
    (
        "question",
        &[
            "how do i unlock the {item}",
            "when does the next season start",
            "what are the rewards for the {map} event",
            "how does matchmaking rank work",
            "can i transfer {item} between characters",
        ],
    ),
];
const ITEMS: &[&str] = &[
    "gold pack",
    "legendary skin",
    "battle pass",
    "mount",
    "starter bundle",
    "crafting kit",
];
const MAPS: &[&str] = &[
    "harbor",
    "desert ruins",
    "frost peak",
    "old town",
    "the arena",
];
const NOISE: &[&str] = &[
    "thanks",
    "asap",
    "really annoyed",
    "this is the second time",
    "help",
    "urgent",
    "today",
    "since yesterday",
];

fn gen(seed: u64, n: usize, dup_rate: f64) -> Vec<Ticket> {
    let mut r = Rng::new(seed);
    let mut out: Vec<Ticket> = Vec::with_capacity(n);
    let mut t = 0.0;
    for i in 0..n {
        t += r.exp(1.5);
        let ticket = if !out.is_empty() && r.chance(dup_rate) {
            let src = out[r.below(out.len())].clone();
            let mut text = src.text.clone();
            text.push_str(&format!(" {}", r.pick(NOISE)));
            Ticket {
                id: 0,
                opened_h: 0.0,
                first_response_h: None,
                text,
                ..src
            }
        } else {
            let (cat, temps) = *r.pick(TEMPLATES);
            let mut text = r
                .pick(temps)
                .replace("{item}", r.pick(ITEMS))
                .replace("{map}", r.pick(MAPS));
            if r.chance(0.5) {
                text = format!("{} {}", text, r.pick(NOISE));
            }
            Ticket {
                id: 0,
                opened_h: 0.0,
                player: format!("p{:04}", r.below(500)),
                text,
                category: cat.into(),
                first_response_h: None,
            }
        };
        let resp = if r.chance(0.9) {
            Some(t + r.exp(8.0))
        } else {
            None
        };
        out.push(Ticket {
            id: i as u64 + 1,
            opened_h: (t * 100.0).round() / 100.0,
            first_response_h: resp.map(|x| (x * 100.0).round() / 100.0),
            ..ticket
        });
    }
    out
}

fn eval(train: &[Ticket], test: &[Ticket]) -> (f64, BTreeMap<String, BTreeMap<String, usize>>) {
    let nb = NaiveBayes::train(train, 1.0);
    let mut conf: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut ok = 0;
    for t in test {
        let (p, _) = nb.predict(&t.text);
        if p == t.category {
            ok += 1;
        }
        *conf
            .entry(t.category.clone())
            .or_default()
            .entry(p)
            .or_default() += 1;
    }
    (ok as f64 / test.len().max(1) as f64, conf)
}

/// Duplicate clusters (ticket indices) via MinHash/LSH + exact Jaccard check.
fn duplicates(tickets: &[Ticket], threshold: f64, seed: u64) -> Vec<Vec<usize>> {
    let mh = MinHasher::new(48, seed);
    let sh: Vec<Vec<u64>> = tickets
        .iter()
        .map(|t| word_shingles(&tokens(&t.text), 2))
        .collect();
    let sigs: Vec<Vec<u64>> = sh.iter().map(|s| mh.signature(s)).collect();
    let mut uf = UnionFind::new(tickets.len());
    for (a, b) in lsh_candidates(&sigs, 16) {
        if jaccard(&sh[a], &sh[b]) >= threshold && tickets[a].player == tickets[b].player {
            uf.union(a, b);
        }
    }
    uf.groups()
}

#[derive(Serialize)]
struct Triaged {
    id: u64,
    category: String,
    confidence: f64,
    queue: &'static str,
    urgent: bool,
    sla_h: f64,
    waited_h: f64,
    breached: bool,
    duplicate_of: Option<u64>,
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            n,
            dup_rate,
            out,
        } => {
            let v = gen(seed, n, dup_rate);
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&v))?;
                    eprintln!("wrote {} tickets to {}", v.len(), p.display());
                }
                None => print!("{}", to_jsonl(&v)),
            }
            Ok(true)
        }
        Cmd::Eval {
            train,
            test,
            min_accuracy,
            json,
        } => {
            let (acc, conf) = eval(&read_jsonl(&train)?, &read_jsonl(&test)?);
            let ok = acc >= min_accuracy;
            if json {
                println!(
                    "{}",
                    to_json_pretty(
                        &serde_json::json!({"accuracy": acc, "confusion": conf, "ok": ok})
                    )
                );
            } else {
                println!("accuracy {acc:.3} (min {min_accuracy})");
                for (truth, row) in &conf {
                    let cells: Vec<String> = row.iter().map(|(p, n)| format!("{p}={n}")).collect();
                    println!("  {truth:<11} -> {}", cells.join(" "));
                }
                println!("{}", if ok { "PASS" } else { "FAIL" });
            }
            Ok(ok)
        }
        Cmd::Triage {
            train,
            input,
            now,
            sla_hours,
            urgent_sla_hours,
            dup_threshold,
            max_breaches,
            seed,
            json,
            out,
        } => {
            let nb = NaiveBayes::train(&read_jsonl::<Ticket>(&train)?, 1.0);
            let tickets: Vec<Ticket> = read_jsonl(&input)?;
            let now = now.unwrap_or_else(|| tickets.iter().map(|t| t.opened_h).fold(0.0, f64::max));
            let mut dup_of: HashMap<usize, u64> = HashMap::new();
            let groups = duplicates(&tickets, dup_threshold, seed);
            for g in &groups {
                for &i in &g[1..] {
                    dup_of.insert(i, tickets[g[0]].id);
                }
            }
            let mut rows = Vec::new();
            let mut by_queue: BTreeMap<&str, usize> = BTreeMap::new();
            for (i, t) in tickets.iter().enumerate() {
                let (cat, conf) = nb.predict(&t.text);
                let (queue, urgent) = route(&cat, &t.text);
                let sla = if urgent { urgent_sla_hours } else { sla_hours };
                let waited = t.first_response_h.unwrap_or(now) - t.opened_h;
                let dup = dup_of.get(&i).copied();
                *by_queue.entry(queue).or_default() += 1;
                rows.push(Triaged {
                    id: t.id,
                    category: cat,
                    confidence: (conf * 1000.0).round() / 1000.0,
                    queue,
                    urgent,
                    sla_h: sla,
                    waited_h: (waited * 100.0).round() / 100.0,
                    breached: waited > sla && dup.is_none(),
                    duplicate_of: dup,
                });
            }
            let breaches: Vec<&Triaged> = rows.iter().filter(|r| r.breached).collect();
            let ok = breaches.len() <= max_breaches;
            let text = if json {
                to_json_pretty(
                    &serde_json::json!({"tickets": rows.len(), "duplicate_clusters": groups.len(),
                    "by_queue": by_queue, "breaches": breaches, "ok": ok}),
                )
            } else {
                let mut s = format!(
                    "{} tickets, {} duplicate cluster(s), {} urgent\nqueues:",
                    rows.len(),
                    groups.len(),
                    rows.iter().filter(|r| r.urgent).count()
                );
                for (q, n) in &by_queue {
                    s.push_str(&format!(" {q}={n}"));
                }
                s.push_str(&format!("\nSLA breaches: {}\n", breaches.len()));
                for b in breaches.iter().take(10) {
                    s.push_str(&format!(
                        "  #{} {} [{}{}] waited {:.1}h > {:.0}h\n",
                        b.id,
                        b.category,
                        b.queue,
                        if b.urgent { ", urgent" } else { "" },
                        b.waited_h,
                        b.sla_h
                    ));
                }
                s.push_str(if ok { "PASS" } else { "FAIL" });
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(ok)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-tickets failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naive_bayes_learns_categories() {
        let train = gen(1, 400, 0.0);
        let test = gen(2, 200, 0.0);
        let (acc, _) = eval(&train, &test);
        assert!(acc > 0.9, "accuracy {acc}");
        let nb = NaiveBayes::train(&train, 1.0);
        assert_eq!(
            nb.predict("i was charged twice for my gold pack").0,
            "billing"
        );
        assert_eq!(
            route("account", "my account was hacked"),
            ("account-recovery", true)
        );
    }

    #[test]
    fn clusters_resubmissions() {
        let mk = |id, player: &str, text: &str| Ticket {
            id,
            opened_h: 0.0,
            player: player.into(),
            text: text.into(),
            category: String::new(),
            first_response_h: None,
        };
        let t = vec![
            mk(1, "a", "game crash when opening the battle pass menu"),
            mk(2, "b", "how does matchmaking rank work"),
            mk(3, "a", "game crash when opening the battle pass menu asap"),
        ];
        assert_eq!(duplicates(&t, 0.6, 1), vec![vec![0, 2]]);
    }
}
