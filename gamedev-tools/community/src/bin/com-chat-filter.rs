//! com-chat-filter: chat filter engine (normalization + Aho–Corasick,
//! allowlist, severity tiers, mask/flag/block) with a seeded chat generator,
//! config linter and throughput benchmark.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use gdt_community::chatgen::{generate, ChatMsg, GenOptions};
use gdt_community::filter::{Action, EngineKind, Filter, FilterConfig, Verdict};
use gdt_community::io::{
    emit, exit_with, read_jsonl, read_text, read_toml, to_json_pretty, to_jsonl,
};
use gdt_community::normalize::normalize_term;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "com-chat-filter",
    version,
    about = "Chat filter engine: normalize, match, allowlist, mask/flag/block"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum FailOn {
    Flag,
    Mask,
    Block,
    Never,
}

#[derive(Clone, Copy, ValueEnum)]
enum Engine {
    Naive,
    Fast,
}

impl From<Engine> for EngineKind {
    fn from(e: Engine) -> Self {
        match e {
            Engine::Naive => EngineKind::Naive,
            Engine::Fast => EngineKind::Fast,
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a seeded, labeled synthetic chat log (JSONL).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        n: usize,
        #[arg(long, default_value_t = 50)]
        players: usize,
        #[arg(long, default_value_t = 0.15)]
        toxic_rate: f64,
        /// Flood/spam bots to add (for com-spam).
        #[arg(long, default_value_t = 0)]
        bots: usize,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Filter every message of a log (.jsonl chat log or plain text lines).
    Scan {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        input: PathBuf,
        /// Exit 1 if any message reaches this action.
        #[arg(long, value_enum, default_value_t = FailOn::Block)]
        fail_on: FailOn,
        #[arg(long, value_enum, default_value_t = Engine::Fast)]
        engine: Engine,
        /// Per-message verdicts (JSONL).
        #[arg(long)]
        verdicts: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check a single message given on the command line.
    Check {
        #[arg(long)]
        config: PathBuf,
        text: String,
        #[arg(long, value_enum, default_value_t = FailOn::Block)]
        fail_on: FailOn,
        #[arg(long)]
        json: bool,
    },
    /// Lint a filter config (dead terms, duplicates, useless allowlist entries).
    Lint {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Measure throughput (messages/sec) on a seeded synthetic log.
    Bench {
        #[arg(long)]
        config: PathBuf,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 100_000)]
        n: usize,
        #[arg(long, default_value_t = 3)]
        iters: usize,
        #[arg(long, value_enum, default_value_t = Engine::Fast)]
        engine: Engine,
        /// Use all cores (rayon) instead of one thread.
        #[arg(long)]
        parallel: bool,
        /// Add this many seeded pseudo-word terms to stress the automaton.
        #[arg(long, default_value_t = 0)]
        synthetic_terms: usize,
        #[arg(long)]
        json: bool,
    },
}

fn threshold(f: FailOn) -> Option<Action> {
    match f {
        FailOn::Flag => Some(Action::Flag),
        FailOn::Mask => Some(Action::Mask),
        FailOn::Block => Some(Action::Block),
        FailOn::Never => None,
    }
}

fn load_filter(path: &Path, engine: Engine) -> Result<Filter> {
    let cfg: FilterConfig = read_toml(path)?;
    Ok(Filter::with_engine(cfg, engine.into())?)
}

fn load_messages(path: &Path) -> Result<Vec<ChatMsg>> {
    if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
        return Ok(read_jsonl(path)?);
    }
    let text = read_text(path)?;
    Ok(text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| ChatMsg {
            id: i as u64 + 1,
            t: i as f64,
            player: String::new(),
            account_age_days: 0.0,
            text: l.to_string(),
            label: String::new(),
            obfuscation: String::new(),
        })
        .collect())
}

#[derive(Serialize)]
struct VerdictLine<'a> {
    id: u64,
    #[serde(flatten)]
    verdict: &'a Verdict,
}

#[derive(Serialize, Default)]
struct ScanSummary {
    messages: usize,
    by_action: BTreeMap<String, usize>,
    by_category: BTreeMap<String, usize>,
    top_terms: Vec<(String, usize)>,
    failing_messages: usize,
    ok: bool,
}

fn action_name(a: Action) -> String {
    format!("{a:?}").to_lowercase()
}

fn scan(
    config: &Path,
    input: &Path,
    fail_on: FailOn,
    engine: Engine,
    verdicts: Option<&Path>,
    json: bool,
    out: Option<&Path>,
) -> Result<bool> {
    let filter = load_filter(config, engine)?;
    let msgs = load_messages(input)?;
    let th = threshold(fail_on);
    let mut sum = ScanSummary {
        messages: msgs.len(),
        ..Default::default()
    };
    let mut terms: BTreeMap<String, usize> = BTreeMap::new();
    let mut lines = String::new();
    for m in &msgs {
        let v = filter.check(&m.text);
        *sum.by_action.entry(action_name(v.action)).or_default() += 1;
        for h in &v.hits {
            *sum.by_category.entry(h.category.clone()).or_default() += 1;
            *terms.entry(h.term.clone()).or_default() += 1;
        }
        if th.is_some_and(|t| v.action >= t) {
            sum.failing_messages += 1;
        }
        if verdicts.is_some() {
            lines.push_str(&serde_json::to_string(&VerdictLine {
                id: m.id,
                verdict: &v,
            })?);
            lines.push('\n');
        }
    }
    if let Some(p) = verdicts {
        gdt_community::io::write_text(p, &lines)?;
    }
    let mut tt: Vec<(String, usize)> = terms.into_iter().collect();
    tt.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    tt.truncate(10);
    sum.top_terms = tt;
    sum.ok = sum.failing_messages == 0;
    let text = if json {
        to_json_pretty(&sum)
    } else {
        let mut s = format!("scanned {} messages\n", sum.messages);
        for (a, n) in &sum.by_action {
            s.push_str(&format!("  {a:<6} {n}\n"));
        }
        for (c, n) in &sum.by_category {
            s.push_str(&format!("  category {c}: {n} hits\n"));
        }
        s.push_str(&format!(
            "{} message(s) at or above the fail threshold -> {}",
            sum.failing_messages,
            if sum.ok { "PASS" } else { "FAIL" }
        ));
        s
    };
    emit(out, &text)?;
    Ok(sum.ok)
}

#[derive(Serialize)]
struct LintIssue {
    level: &'static str,
    message: String,
}

fn lint(cfg: &FilterConfig) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    let mut seen: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let allow: Vec<(String, Vec<u8>)> = cfg
        .allowlist
        .iter()
        .map(|a| (a.clone(), normalize_term(a)))
        .collect();
    for t in &cfg.terms {
        let n = normalize_term(&t.term);
        if n.is_empty() {
            issues.push(LintIssue {
                level: "error",
                message: format!("term {:?} normalizes to nothing", t.term),
            });
            continue;
        }
        if let Some(prev) = seen.get(&n) {
            issues.push(LintIssue {
                level: "error",
                message: format!(
                    "term {:?} duplicates {:?} after normalization ({})",
                    t.term,
                    prev,
                    String::from_utf8_lossy(&n)
                ),
            });
        } else {
            seen.insert(n.clone(), t.term.clone());
        }
        for (a, an) in &allow {
            if *an == n {
                issues.push(LintIssue {
                    level: "error",
                    message: format!(
                        "term {:?} can never fire: allowlist entry {a:?} equals it",
                        t.term
                    ),
                });
            }
        }
        if n.len() <= 3 && !t.whole_word {
            issues.push(LintIssue {
                level: "warning",
                message: format!(
                    "short term {:?} without whole_word risks false positives",
                    t.term
                ),
            });
        }
    }
    for (a, an) in &allow {
        let useful = seen
            .keys()
            .any(|k| an.windows(k.len()).any(|w| w == k.as_slice()));
        if !useful {
            issues.push(LintIssue {
                level: "warning",
                message: format!("allowlist entry {a:?} contains no term; it has no effect"),
            });
        }
    }
    issues
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            n,
            players,
            toxic_rate,
            bots,
            out,
        } => {
            let opts = GenOptions {
                n,
                players,
                toxic_rate,
                bots,
                ..Default::default()
            };
            let msgs = generate(&opts, seed);
            let s = to_jsonl(&msgs);
            match out {
                Some(p) => {
                    gdt_community::io::write_text(&p, &s)?;
                    eprintln!("wrote {} messages to {}", msgs.len(), p.display());
                }
                None => print!("{s}"),
            }
            Ok(true)
        }
        Cmd::Scan {
            config,
            input,
            fail_on,
            engine,
            verdicts,
            json,
            out,
        } => scan(
            &config,
            &input,
            fail_on,
            engine,
            verdicts.as_deref(),
            json,
            out.as_deref(),
        ),
        Cmd::Check {
            config,
            text,
            fail_on,
            json,
        } => {
            let f = load_filter(&config, Engine::Fast)?;
            let v = f.check(&text);
            if json {
                println!("{}", to_json_pretty(&v));
            } else {
                println!("action: {}", action_name(v.action));
                for h in &v.hits {
                    println!(
                        "  {} [{}:{:?}] at {}..{} -> {}",
                        h.term,
                        h.category,
                        h.severity,
                        h.start,
                        h.end,
                        action_name(h.action)
                    );
                }
                println!("display: {}", v.display.as_deref().unwrap_or("<blocked>"));
            }
            Ok(!threshold(fail_on).is_some_and(|t| v.action >= t))
        }
        Cmd::Lint { config, json } => {
            let cfg: FilterConfig = read_toml(&config)?;
            let issues = lint(&cfg);
            let errors = issues.iter().filter(|i| i.level == "error").count();
            if json {
                println!("{}", to_json_pretty(&issues));
            } else {
                for i in &issues {
                    println!("{}: {}", i.level, i.message);
                }
                println!(
                    "{} term(s), {} allowlist entr(ies), {} error(s), {} warning(s)",
                    cfg.terms.len(),
                    cfg.allowlist.len(),
                    errors,
                    issues.len() - errors
                );
            }
            Ok(errors == 0)
        }
        Cmd::Bench {
            config,
            seed,
            n,
            iters,
            engine,
            parallel,
            synthetic_terms,
            json,
        } => {
            let mut cfg: FilterConfig = read_toml(&config)?;
            let mut rng = gdt_community::rng::Rng::new(seed ^ 0xABCD);
            for _ in 0..synthetic_terms {
                let len = 5 + rng.below(5);
                let term: String = (0..len)
                    .map(|_| (b'a' + rng.below(26) as u8) as char)
                    .collect();
                cfg.terms.push(gdt_community::filter::TermCfg {
                    term,
                    category: "synthetic".into(),
                    severity: gdt_community::filter::Severity::Low,
                    whole_word: false,
                });
            }
            let f = Filter::with_engine(cfg, engine.into())?;
            let msgs = generate(
                &GenOptions {
                    n,
                    ..Default::default()
                },
                seed,
            );
            let bytes: usize = msgs.iter().map(|m| m.text.len()).sum();
            let mut best = f64::INFINITY;
            let mut checksum = 0u64;
            for _ in 0..iters.max(1) {
                let t0 = Instant::now();
                checksum = if parallel {
                    use rayon::prelude::*;
                    msgs.par_iter()
                        .map(|m| digest(&f.check(&m.text)))
                        .reduce(|| 0, u64::wrapping_add)
                } else {
                    msgs.iter()
                        .map(|m| digest(&f.check(&m.text)))
                        .fold(0, u64::wrapping_add)
                };
                best = best.min(t0.elapsed().as_secs_f64());
            }
            let mps = n as f64 / best;
            let mbs = bytes as f64 / best / 1e6;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"messages": n, "bytes": bytes, "best_secs": best,
                        "msgs_per_sec": mps, "mb_per_sec": mbs, "checksum": checksum,
                        "states": f.automaton_states(), "parallel": parallel})
                );
            } else {
                println!(
                    "{n} messages ({bytes} bytes), best of {iters}: {best:.4}s -> {mps:.0} msgs/s, {mbs:.1} MB/s (checksum {checksum:016x}, {} states)",
                    f.automaton_states()
                );
            }
            Ok(true)
        }
    }
}

/// Order-independent digest of a verdict, so serial and parallel runs (and
/// both engines) can be compared.
fn digest(v: &Verdict) -> u64 {
    let mut h = gdt_community::rng::mix64(v.action as u64 + 1);
    for x in &v.hits {
        h = gdt_community::rng::mix64(
            h ^ (x.start as u64) << 20
                ^ x.end as u64
                ^ gdt_community::rng::fnv1a(x.term.as_bytes()),
        );
    }
    if let Some(d) = &v.display {
        h ^= gdt_community::rng::fnv1a(d.as_bytes());
    }
    h >> 8
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    exit_with(run(cli).context("com-chat-filter failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_finds_dead_and_duplicate_terms() {
        let cfg = FilterConfig::from_toml_str(
            "allowlist=[\"scam\",\"zzz\"]\n[[terms]]\nterm=\"scam\"\ncategory=\"f\"\nseverity=\"high\"\n[[terms]]\nterm=\"Sc4m\"\ncategory=\"f\"\nseverity=\"low\"\n",
            "t",
        )
        .unwrap();
        let issues = lint(&cfg);
        assert!(issues.iter().any(|i| i.message.contains("duplicates")));
        assert!(issues.iter().any(|i| i.message.contains("never fire")));
        assert!(issues.iter().any(|i| i.message.contains("no effect")));
    }

    #[test]
    fn digest_is_stable() {
        let cfg = FilterConfig::from_toml_str(
            "[[terms]]\nterm=\"meanie\"\ncategory=\"h\"\nseverity=\"low\"\n",
            "t",
        )
        .unwrap();
        let f = Filter::new(cfg).unwrap();
        assert_eq!(digest(&f.check("meanie")), digest(&f.check("meanie")));
        assert_ne!(digest(&f.check("meanie")), digest(&f.check("hello")));
    }
}
