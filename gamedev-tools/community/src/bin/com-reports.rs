//! com-reports: player-report triage with reporter credibility and
//! brigading (mass false-report) detection.
//!
//! Reporter credibility is the Beta(1,1) posterior mean of their past upheld
//! vs rejected reports, discounted for brand-new accounts. Reports per target
//! are aggregated collusion-resistantly: each party/clan contributes
//! `sqrt(sum of weights)` instead of the sum. Bursts of reports on one target
//! inside a short window are tested for brigading signals (one dominant
//! party, low credibility, new accounts).

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{emit, exit_with, read_jsonl, to_json_pretty, to_jsonl, write_text};
use gdt_community::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-reports",
    version,
    about = "Player report triage: reporter credibility, collusion-resistant priority, brigade detection"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Triage a report log (JSONL).
    Triage {
        #[arg(long)]
        input: PathBuf,
        /// Burst window in minutes.
        #[arg(long, default_value_t = 30.0)]
        window_min: f64,
        /// Minimum reports in a burst to test for brigading.
        #[arg(long, default_value_t = 5)]
        min_burst: usize,
        /// Brigade score (0..1) at or above which a burst is a brigade.
        #[arg(long, default_value_t = 0.6)]
        brigade_threshold: f64,
        /// Fail if more brigades than this are found.
        #[arg(long, default_value_t = 0)]
        max_brigades: usize,
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate seeded synthetic reports (optionally with brigades).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 600)]
        n: usize,
        #[arg(long, default_value_t = 0)]
        brigades: usize,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Report {
    /// Minutes since the start of the log.
    t: f64,
    reporter: String,
    target: String,
    reason: String,
    #[serde(default)]
    party: String,
    #[serde(default)]
    reporter_age_days: f64,
    /// Reporter's past reports that were upheld / rejected.
    #[serde(default)]
    upheld: u32,
    #[serde(default)]
    rejected: u32,
}

fn credibility(r: &Report) -> f64 {
    let base = (r.upheld as f64 + 1.0) / ((r.upheld + r.rejected) as f64 + 2.0);
    let age = if r.reporter_age_days < 1.0 {
        0.5
    } else if r.reporter_age_days < 7.0 {
        0.75
    } else {
        1.0
    };
    base * age
}

#[derive(Debug, Serialize)]
struct Brigade {
    target: String,
    start_min: f64,
    reports: usize,
    dominant_party_share: f64,
    mean_credibility: f64,
    new_account_share: f64,
    score: f64,
}

#[derive(Debug, Serialize)]
struct TargetRow {
    target: String,
    reports: usize,
    distinct_reporters: usize,
    priority: f64,
    top_reason: String,
    brigaded: bool,
}

fn party_key(r: &Report) -> String {
    if r.party.is_empty() {
        format!("solo:{}", r.reporter)
    } else {
        r.party.clone()
    }
}

/// Collusion-resistant priority: per party sqrt(sum credibility), summed.
fn priority(reports: &[&Report]) -> f64 {
    let mut by_party: BTreeMap<String, (f64, Vec<&str>)> = BTreeMap::new();
    for r in reports {
        let e = by_party.entry(party_key(r)).or_default();
        // one reporter counts once per target
        if !e.1.contains(&r.reporter.as_str()) {
            e.0 += credibility(r);
            e.1.push(&r.reporter);
        }
    }
    by_party.values().map(|(w, _)| w.sqrt()).sum()
}

/// Brigade score of a burst: average of the three signals.
fn brigade_signals(burst: &[&Report]) -> (f64, f64, f64, f64) {
    let n = burst.len() as f64;
    let mut parties: BTreeMap<String, usize> = BTreeMap::new();
    for r in burst {
        if !r.party.is_empty() {
            *parties.entry(r.party.clone()).or_default() += 1;
        }
    }
    let dom = parties.values().copied().max().unwrap_or(0) as f64 / n;
    let cred = burst.iter().map(|r| credibility(r)).sum::<f64>() / n;
    let newacc = burst.iter().filter(|r| r.reporter_age_days < 7.0).count() as f64 / n;
    let score = (dom + (1.0 - (cred / 0.5).min(1.0)) + newacc) / 3.0;
    (dom, cred, newacc, score)
}

fn triage(
    reports: &[Report],
    window: f64,
    min_burst: usize,
    threshold: f64,
) -> (Vec<TargetRow>, Vec<Brigade>) {
    let mut by_target: BTreeMap<&str, Vec<&Report>> = BTreeMap::new();
    for r in reports {
        by_target.entry(&r.target).or_default().push(r);
    }
    let mut rows = Vec::new();
    let mut brigades = Vec::new();
    for (target, mut rs) in by_target {
        rs.sort_by(|a, b| a.t.total_cmp(&b.t));
        // Sliding-window bursts (two pointers); report the densest maximal ones.
        let mut brigaded_idx = vec![false; rs.len()];
        let mut i = 0;
        while i < rs.len() {
            let mut j = i;
            while j + 1 < rs.len() && rs[j + 1].t - rs[i].t <= window {
                j += 1;
            }
            let burst = &rs[i..=j];
            if burst.len() >= min_burst {
                let (dom, cred, newacc, score) = brigade_signals(burst);
                if score >= threshold {
                    brigades.push(Brigade {
                        target: target.to_string(),
                        start_min: burst[0].t,
                        reports: burst.len(),
                        dominant_party_share: dom,
                        mean_credibility: cred,
                        new_account_share: newacc,
                        score,
                    });
                    for k in i..=j {
                        brigaded_idx[k] = true;
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
        // Brigaded reports are excluded from the priority (kept for audit).
        let kept: Vec<&Report> = rs
            .iter()
            .zip(&brigaded_idx)
            .filter(|(_, b)| !**b)
            .map(|(r, _)| *r)
            .collect();
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &rs {
            *reasons.entry(&r.reason).or_default() += 1;
        }
        let top_reason = reasons
            .iter()
            .max_by_key(|(_, n)| **n)
            .map(|(k, _)| k.to_string())
            .unwrap_or_default();
        let mut reporters: Vec<&str> = rs.iter().map(|r| r.reporter.as_str()).collect();
        reporters.sort_unstable();
        reporters.dedup();
        rows.push(TargetRow {
            target: target.to_string(),
            reports: rs.len(),
            distinct_reporters: reporters.len(),
            priority: (priority(&kept) * 1000.0).round() / 1000.0,
            top_reason,
            brigaded: brigaded_idx.iter().any(|&b| b),
        });
    }
    rows.sort_by(|a, b| {
        b.priority
            .total_cmp(&a.priority)
            .then(a.target.cmp(&b.target))
    });
    (rows, brigades)
}

fn gen(seed: u64, n: usize, brigades: usize) -> Vec<Report> {
    let mut r = Rng::new(seed);
    let reasons = [
        "harassment",
        "cheating",
        "spam",
        "griefing",
        "offensive_name",
    ];
    let span = 7.0 * 24.0 * 60.0;
    let mut v: Vec<Report> = (0..n)
        .map(|_| {
            let toxic = r.chance(0.4);
            let target = if toxic {
                format!("p{:03}", r.below(20))
            } else {
                format!("p{:03}", 20 + r.below(800))
            };
            let upheld = r.below(15) as u32;
            Report {
                t: (r.range_f64(0.0, span) * 10.0).round() / 10.0,
                reporter: format!("r{:04}", r.below(2000)),
                target,
                reason: r.pick(&reasons).to_string(),
                party: if r.chance(0.3) {
                    format!("party{}", r.below(300))
                } else {
                    String::new()
                },
                reporter_age_days: (r.range_f64(3.0, 1000.0) * 10.0).round() / 10.0,
                upheld,
                rejected: r.below(5) as u32,
            }
        })
        .collect();
    for b in 0..brigades {
        let target = format!("streamer{b}");
        let t0 = r.range_f64(0.0, span - 60.0);
        let party = format!("clan_raid{b}");
        for k in 0..(8 + r.below(6)) {
            v.push(Report {
                t: ((t0 + r.range_f64(0.0, 12.0)) * 10.0).round() / 10.0,
                reporter: format!("raider{b}_{k}"),
                target: target.clone(),
                reason: "cheating".into(),
                party: party.clone(),
                reporter_age_days: (r.range_f64(0.0, 5.0) * 10.0).round() / 10.0,
                upheld: 0,
                rejected: r.below(6) as u32,
            });
        }
    }
    v.sort_by(|a, b| a.t.total_cmp(&b.t));
    v
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            n,
            brigades,
            out,
        } => {
            let v = gen(seed, n, brigades);
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&v))?;
                    eprintln!("wrote {} reports to {}", v.len(), p.display());
                }
                None => print!("{}", to_jsonl(&v)),
            }
            Ok(true)
        }
        Cmd::Triage {
            input,
            window_min,
            min_burst,
            brigade_threshold,
            max_brigades,
            top,
            json,
            out,
        } => {
            let reports: Vec<Report> = read_jsonl(&input)?;
            let (rows, brigades) = triage(&reports, window_min, min_burst, brigade_threshold);
            let ok = brigades.len() <= max_brigades;
            let text = if json {
                to_json_pretty(
                    &serde_json::json!({"reports": reports.len(), "targets": rows.len(),
                    "brigades": brigades, "queue_top": &rows[..rows.len().min(top)], "ok": ok}),
                )
            } else {
                let mut s = format!("{} reports on {} targets\ntarget        reports  reporters  priority  reason\n", reports.len(), rows.len());
                for r in rows.iter().take(top) {
                    s.push_str(&format!(
                        "  {:<12} {:>5}  {:>9}  {:>8.3}  {}{}\n",
                        r.target,
                        r.reports,
                        r.distinct_reporters,
                        r.priority,
                        r.top_reason,
                        if r.brigaded {
                            "  (brigade excluded)"
                        } else {
                            ""
                        }
                    ));
                }
                for b in &brigades {
                    s.push_str(&format!(
                        "BRIGADE on {} at {:.0} min: {} reports, party share {:.2}, credibility {:.2}, new accounts {:.2} (score {:.2})\n",
                        b.target, b.start_min, b.reports, b.dominant_party_share, b.mean_credibility, b.new_account_share, b.score
                    ));
                }
                s.push_str(&format!(
                    "{} brigade(s) -> {}",
                    brigades.len(),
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
    exit_with(run(Cli::parse()).context("com-reports failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(
        t: f64,
        reporter: &str,
        target: &str,
        party: &str,
        age: f64,
        upheld: u32,
        rejected: u32,
    ) -> Report {
        Report {
            t,
            reporter: reporter.into(),
            target: target.into(),
            reason: "cheating".into(),
            party: party.into(),
            reporter_age_days: age,
            upheld,
            rejected,
        }
    }

    #[test]
    fn party_reports_have_diminishing_weight() {
        let solo: Vec<Report> = (0..4)
            .map(|i| rep(0.0, &format!("s{i}"), "x", "", 100.0, 8, 0))
            .collect();
        let party: Vec<Report> = (0..4)
            .map(|i| rep(0.0, &format!("q{i}"), "x", "clan", 100.0, 8, 0))
            .collect();
        let ps = priority(&solo.iter().collect::<Vec<_>>());
        let pp = priority(&party.iter().collect::<Vec<_>>());
        assert!(ps > 1.9 * pp, "{ps} vs {pp}");
        assert!(
            credibility(&rep(0.0, "a", "b", "", 0.5, 0, 0))
                < credibility(&rep(0.0, "a", "b", "", 30.0, 0, 0))
        );
    }

    #[test]
    fn detects_brigade_not_organic_reports() {
        let (_, b) = triage(&gen(4, 600, 0), 30.0, 5, 0.6);
        assert!(b.is_empty(), "{b:?}");
        let (rows, b) = triage(&gen(4, 600, 2), 30.0, 5, 0.6);
        assert_eq!(b.len(), 2);
        assert!(rows
            .iter()
            .filter(|r| r.target.starts_with("streamer"))
            .all(|r| r.brigaded && r.priority == 0.0));
    }
}
