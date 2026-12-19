//! com-health: community health dashboard from moderation event logs.
//!
//! Metrics: reports per 1k matches, time-to-action (report → sanction on the
//! same target; median and p90), report action rate, 30-day re-offense rate
//! after a first sanction, appeal rate and false-positive (overturned) appeal
//! rate. Rendered as Markdown with ✅/❌ against TOML thresholds.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{
    emit, exit_with, read_jsonl, read_toml, to_json_pretty, to_jsonl, write_text,
};
use gdt_community::rng::Rng;
use gdt_community::stats::{median, quantile, ratio};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-health",
    version,
    about = "Community health metrics from event logs, as Markdown with thresholds"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compute metrics and compare to thresholds.
    Report {
        #[arg(long)]
        events: PathBuf,
        #[arg(long)]
        thresholds: PathBuf,
        /// Re-offense window in hours.
        #[arg(long, default_value_t = 720.0)]
        reoffense_window_h: f64,
        /// Reports older than this (hours) before a sanction are not counted
        /// as having led to it.
        #[arg(long, default_value_t = 72.0)]
        lookback_h: f64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate a seeded synthetic event log.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 90)]
        days: usize,
        #[arg(long, default_value_t = 400)]
        matches_per_day: usize,
        /// Mean moderator response delay in hours.
        #[arg(long, default_value_t = 6.0)]
        mod_delay_h: f64,
        /// Probability an appeal is overturned.
        #[arg(long, default_value_t = 0.08)]
        overturn_rate: f64,
        /// How much a first sanction reduces further offending (0..1).
        #[arg(long, default_value_t = 0.85)]
        deterrence: f64,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Event {
    t: f64,
    kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    outcome: String,
}

#[derive(Debug, Deserialize)]
struct Bound {
    min: Option<f64>,
    max: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Thresholds {
    metrics: BTreeMap<String, Bound>,
}

fn metrics(events: &[Event], window: f64, lookback: f64) -> BTreeMap<String, f64> {
    let mut ev: Vec<&Event> = events.iter().collect();
    ev.sort_by(|a, b| a.t.total_cmp(&b.t));
    let count = |k: &str| ev.iter().filter(|e| e.kind == k).count() as f64;
    let matches = count("match");
    let reports = count("report");
    let sanctions = count("sanction");
    let appeals = count("appeal");
    let results: Vec<&&Event> = ev.iter().filter(|e| e.kind == "appeal_result").collect();
    let overturned = results.iter().filter(|e| e.outcome == "overturned").count() as f64;
    // Time to action: open reports per target, closed by the next sanction.
    // Only reports inside the look-back window count as having led to it.
    let mut open: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    let mut tta = Vec::new();
    let mut reported_targets: BTreeMap<&str, bool> = BTreeMap::new();
    let mut sanctions_by: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for e in &ev {
        match e.kind.as_str() {
            "report" => {
                open.entry(&e.target).or_default().push(e.t);
                reported_targets.entry(&e.target).or_insert(false);
            }
            "sanction" => {
                if let Some(ts) = open.remove(e.target.as_str()) {
                    if let Some(t0) = ts.into_iter().find(|&t0| e.t - t0 <= lookback) {
                        tta.push(e.t - t0);
                    }
                }
                if let Some(v) = reported_targets.get_mut(e.target.as_str()) {
                    *v = true;
                }
                sanctions_by.entry(&e.target).or_default().push(e.t);
            }
            _ => {}
        }
    }
    let end = ev.last().map(|e| e.t).unwrap_or(0.0);
    let (mut eligible, mut reoff) = (0usize, 0usize);
    for ts in sanctions_by.values() {
        let first = ts[0];
        if first + window > end {
            continue; // not observed long enough
        }
        eligible += 1;
        if ts.iter().skip(1).any(|&t| t - first <= window) {
            reoff += 1;
        }
    }
    let actioned = reported_targets.values().filter(|&&v| v).count() as f64;
    let mut m = BTreeMap::new();
    m.insert("matches".into(), matches);
    m.insert("reports".into(), reports);
    m.insert("sanctions".into(), sanctions);
    m.insert(
        "reports_per_1k_matches".into(),
        ratio(reports * 1000.0, matches),
    );
    m.insert("median_time_to_action_h".into(), median(&tta));
    m.insert("p90_time_to_action_h".into(), quantile(&tta, 0.9));
    m.insert(
        "report_action_rate".into(),
        ratio(actioned, reported_targets.len() as f64),
    );
    m.insert(
        "reoffense_rate_30d".into(),
        ratio(reoff as f64, eligible as f64),
    );
    m.insert("appeal_rate".into(), ratio(appeals, sanctions));
    m.insert(
        "false_positive_appeal_rate".into(),
        ratio(overturned, results.len() as f64),
    );
    m
}

#[derive(Debug, Serialize)]
struct Check {
    metric: String,
    value: f64,
    min: Option<f64>,
    max: Option<f64>,
    ok: bool,
}

fn evaluate(m: &BTreeMap<String, f64>, th: &Thresholds) -> Result<Vec<Check>> {
    th.metrics
        .iter()
        .map(|(k, b)| {
            let v = *m
                .get(k)
                .with_context(|| format!("unknown metric {k:?} in thresholds"))?;
            let ok = b.min.is_none_or(|x| v >= x) && b.max.is_none_or(|x| v <= x);
            Ok(Check {
                metric: k.clone(),
                value: v,
                min: b.min,
                max: b.max,
                ok,
            })
        })
        .collect()
}

fn markdown(m: &BTreeMap<String, f64>, checks: &[Check]) -> String {
    let mut s = String::from("# Community health\n\n");
    s.push_str(&format!(
        "{} matches, {} reports, {} sanctions\n\n| metric | value | target | status |\n|---|---:|---|:---:|\n",
        m["matches"], m["reports"], m["sanctions"]
    ));
    for c in checks {
        let target = match (c.min, c.max) {
            (Some(a), Some(b)) => format!("{a} – {b}"),
            (Some(a), None) => format!("≥ {a}"),
            (None, Some(b)) => format!("≤ {b}"),
            _ => "-".into(),
        };
        s.push_str(&format!(
            "| {} | {:.3} | {} | {} |\n",
            c.metric,
            c.value,
            target,
            if c.ok { "✅" } else { "❌" }
        ));
    }
    let extra: Vec<String> = m
        .iter()
        .filter(|(k, _)| !checks.iter().any(|c| &c.metric == *k))
        .filter(|(k, _)| !["matches", "reports", "sanctions"].contains(&k.as_str()))
        .map(|(k, v)| format!("- {k}: {v:.3}"))
        .collect();
    if !extra.is_empty() {
        s.push_str(&format!("\nUntracked metrics:\n{}\n", extra.join("\n")));
    }
    let failed = checks.iter().filter(|c| !c.ok).count();
    s.push_str(&format!(
        "\n**{}**: {} of {} thresholds met\n",
        if failed == 0 { "PASS" } else { "FAIL" },
        checks.len() - failed,
        checks.len()
    ));
    s
}

fn gen(
    seed: u64,
    days: usize,
    mpd: usize,
    delay: f64,
    overturn: f64,
    deterrence: f64,
) -> Vec<Event> {
    let mut r = Rng::new(seed);
    let mut v = Vec::new();
    let players = 3000;
    // A minority of players produce most reports.
    let toxic: Vec<usize> = (0..players / 20).map(|_| r.below(players)).collect();
    let mut sanctioned = vec![false; players];
    for d in 0..days {
        for _ in 0..mpd {
            let t = d as f64 * 24.0 + r.range_f64(0.0, 24.0);
            v.push(Event {
                t,
                kind: "match".into(),
                target: String::new(),
                outcome: String::new(),
            });
            if r.chance(0.03) {
                let target = if r.chance(0.7) {
                    *r.pick(&toxic)
                } else {
                    r.below(players)
                };
                let name = format!("p{target:04}");
                v.push(Event {
                    t,
                    kind: "report".into(),
                    target: name.clone(),
                    outcome: String::new(),
                });
                // Valid reports (mostly on toxic players) lead to sanctions.
                let p = if sanctioned[target] {
                    0.6 * (1.0 - deterrence)
                } else {
                    0.6
                };
                let valid = toxic.contains(&target) && r.chance(p);
                if valid {
                    sanctioned[target] = true;
                    let ts = t + r.exp(delay);
                    v.push(Event {
                        t: ts,
                        kind: "sanction".into(),
                        target: name.clone(),
                        outcome: String::new(),
                    });
                    if r.chance(0.3) {
                        let ta = ts + r.exp(12.0);
                        v.push(Event {
                            t: ta,
                            kind: "appeal".into(),
                            target: name.clone(),
                            outcome: String::new(),
                        });
                        let outcome = if r.chance(overturn) {
                            "overturned"
                        } else {
                            "upheld"
                        };
                        v.push(Event {
                            t: ta + r.exp(24.0),
                            kind: "appeal_result".into(),
                            target: name,
                            outcome: outcome.into(),
                        });
                    }
                }
            }
        }
    }
    for e in &mut v {
        e.t = (e.t * 100.0).round() / 100.0;
    }
    v.sort_by(|a, b| a.t.total_cmp(&b.t));
    v
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            days,
            matches_per_day,
            mod_delay_h,
            overturn_rate,
            deterrence,
            out,
        } => {
            let v = gen(
                seed,
                days,
                matches_per_day,
                mod_delay_h,
                overturn_rate,
                deterrence,
            );
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&v))?;
                    eprintln!("wrote {} events to {}", v.len(), p.display());
                }
                None => print!("{}", to_jsonl(&v)),
            }
            Ok(true)
        }
        Cmd::Report {
            events,
            thresholds,
            reoffense_window_h,
            lookback_h,
            json,
            out,
        } => {
            let ev: Vec<Event> = read_jsonl(&events)?;
            let th: Thresholds = read_toml(&thresholds)?;
            let m = metrics(&ev, reoffense_window_h, lookback_h);
            let checks = evaluate(&m, &th)?;
            let ok = checks.iter().all(|c| c.ok);
            let text = if json {
                to_json_pretty(&serde_json::json!({"metrics": m, "checks": checks, "ok": ok}))
            } else {
                markdown(&m, &checks)
            };
            emit(out.as_deref(), &text)?;
            Ok(ok)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-health failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(t: f64, kind: &str, target: &str, outcome: &str) -> Event {
        Event {
            t,
            kind: kind.into(),
            target: target.into(),
            outcome: outcome.into(),
        }
    }

    #[test]
    fn computes_core_metrics() {
        let ev = vec![
            e(0.0, "match", "", ""),
            e(0.0, "match", "", ""),
            e(1.0, "report", "a", ""),
            e(2.0, "report", "a", ""),
            e(5.0, "sanction", "a", ""),
            e(6.0, "report", "b", ""),
            e(7.0, "appeal", "a", ""),
            e(8.0, "appeal_result", "a", "overturned"),
            e(20.0, "sanction", "a", ""),
            e(100.0, "match", "", ""),
        ];
        let m = metrics(&ev, 50.0, 168.0);
        assert_eq!(m["reports_per_1k_matches"], 1000.0);
        assert_eq!(m["median_time_to_action_h"], 4.0);
        assert_eq!(m["report_action_rate"], 0.5);
        assert_eq!(m["reoffense_rate_30d"], 1.0);
        assert_eq!(m["false_positive_appeal_rate"], 1.0);
    }

    #[test]
    fn thresholds_pass_and_fail() {
        let th: Thresholds =
            toml::from_str("[metrics.p90_time_to_action_h]\nmax = 48.0\n").unwrap();
        let healthy = metrics(&gen(1, 60, 200, 4.0, 0.05, 0.85), 720.0, 168.0);
        assert!(evaluate(&healthy, &th).unwrap()[0].ok);
        let slow = metrics(&gen(1, 60, 200, 60.0, 0.05, 0.85), 720.0, 168.0);
        assert!(!evaluate(&slow, &th).unwrap()[0].ok);
        let bad: Thresholds = toml::from_str("[metrics.nope]\nmax = 1.0\n").unwrap();
        assert!(evaluate(&healthy, &bad).is_err());
    }
}
