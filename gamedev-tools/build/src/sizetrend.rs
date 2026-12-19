//! `ship-size-trend`: build-size history tracker.
//!
//! History is a JSON-lines file of per-build entries (total + per-component
//! sizes). The checker compares the latest build with the rolling median of
//! the previous window (total and components), detects step changes across
//! the history and renders an ASCII sparkline / Markdown report.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::common::{atomic_write, read_string, GdtError, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub build: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub date: String,
    pub total: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<String, u64>,
}

/// Loads a JSON-lines history file (missing file = empty history).
pub fn load(path: &Path) -> Result<Vec<Entry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = read_string(path)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let e: Entry = serde_json::from_str(line)
            .map_err(|e| GdtError::parse(path, format!("line {}: {e}", i + 1)))?;
        out.push(e);
    }
    Ok(out)
}

/// Appends an entry and rewrites the history atomically.
pub fn append(path: &Path, entry: Entry) -> Result<usize> {
    let mut hist = load(path)?;
    if hist.iter().any(|e| e.build == entry.build) {
        return Err(GdtError::Invalid(format!(
            "build '{}' already in history",
            entry.build
        )));
    }
    hist.push(entry);
    let mut text = String::new();
    for e in &hist {
        text.push_str(&serde_json::to_string(e).map_err(|e| GdtError::Invalid(e.to_string()))?);
        text.push('\n');
    }
    atomic_write(path, text.as_bytes())?;
    Ok(hist.len())
}

/// Median of a slice (average of middle pair for even lengths).
pub fn median(vals: &[u64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    let mut v = vals.to_vec();
    v.sort_unstable();
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2] as f64
    } else {
        (v[n / 2 - 1] as f64 + v[n / 2] as f64) / 2.0
    })
}

fn pct(new: f64, base: f64) -> f64 {
    if base == 0.0 {
        if new == 0.0 {
            0.0
        } else {
            100.0
        }
    } else {
        (new - base) / base * 100.0
    }
}

/// Renders an 8-level Unicode sparkline.
pub fn sparkline(vals: &[u64]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let (Some(&lo), Some(&hi)) = (vals.iter().min(), vals.iter().max()) else {
        return String::new();
    };
    vals.iter()
        .map(|&v| {
            if hi == lo {
                BARS[3]
            } else {
                BARS[(((v - lo) as f64 / (hi - lo) as f64) * 7.0).round() as usize]
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct Regression {
    pub name: String,
    pub latest: u64,
    pub baseline: f64,
    pub delta_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepChange {
    pub at_build: String,
    pub before: f64,
    pub after: f64,
    pub delta_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrendReport {
    pub builds: usize,
    pub latest: Option<String>,
    pub sparkline: String,
    pub regressions: Vec<Regression>,
    pub steps: Vec<StepChange>,
    pub budget_exceeded: bool,
    pub passed: bool,
}

/// Detects persistent step changes: the median of `window` builds after a
/// point differs from the median of `window` builds before it by more than
/// `threshold` percent. Adjacent detections keep the largest change.
pub fn step_changes(hist: &[Entry], window: usize, threshold: f64) -> Vec<StepChange> {
    let w = window.max(1);
    let totals: Vec<u64> = hist.iter().map(|e| e.total).collect();
    let mut out: Vec<(usize, f64, StepChange)> = Vec::new();
    if totals.len() < 2 * w {
        return Vec::new();
    }
    for i in w..=totals.len() - w {
        let before = median(&totals[i - w..i]).unwrap_or(0.0);
        let after = median(&totals[i..i + w]).unwrap_or(0.0);
        let d = pct(after, before);
        if d.abs() > threshold {
            // within-window spread: a clean split has low spread on both sides
            let spread = spread(&totals[i - w..i], before) + spread(&totals[i..i + w], after);
            let sc = StepChange {
                at_build: hist[i].build.clone(),
                before,
                after,
                delta_percent: d,
            };
            match out.last_mut() {
                Some((j, sp, prev)) if i - *j < w => {
                    let better = d.abs() > prev.delta_percent.abs() + 1e-9
                        || ((d.abs() - prev.delta_percent.abs()).abs() <= 1e-9 && spread < *sp);
                    if better {
                        *j = i;
                        *sp = spread;
                        *prev = sc;
                    }
                }
                _ => out.push((i, spread, sc)),
            }
        }
    }
    out.into_iter().map(|(_, _, s)| s).collect()
}

fn spread(vals: &[u64], center: f64) -> f64 {
    vals.iter().map(|&v| (v as f64 - center).abs()).sum()
}

/// Checks the latest build against the rolling median of the previous
/// `window` builds. Regressions above `threshold` percent fail; so does an
/// optional absolute `budget` on the total.
pub fn check(hist: &[Entry], window: usize, threshold: f64, budget: Option<u64>) -> TrendReport {
    let totals: Vec<u64> = hist.iter().map(|e| e.total).collect();
    let mut regressions = Vec::new();
    let mut budget_exceeded = false;
    if let Some((last, prev)) = hist.split_last() {
        let start = prev.len().saturating_sub(window.max(1));
        let base = &prev[start..];
        if let Some(m) = median(&base.iter().map(|e| e.total).collect::<Vec<_>>()) {
            let d = pct(last.total as f64, m);
            if d > threshold {
                regressions.push(Regression {
                    name: "total".into(),
                    latest: last.total,
                    baseline: m,
                    delta_percent: d,
                });
            }
        }
        for (name, &size) in &last.components {
            let vals: Vec<u64> = base
                .iter()
                .filter_map(|e| e.components.get(name).copied())
                .collect();
            if let Some(m) = median(&vals) {
                let d = pct(size as f64, m);
                if d > threshold {
                    regressions.push(Regression {
                        name: format!("component:{name}"),
                        latest: size,
                        baseline: m,
                        delta_percent: d,
                    });
                }
            }
        }
        budget_exceeded = budget.is_some_and(|b| last.total > b);
    }
    TrendReport {
        builds: hist.len(),
        latest: hist.last().map(|e| e.build.clone()),
        sparkline: sparkline(&totals),
        steps: step_changes(hist, window, threshold),
        passed: regressions.is_empty() && !budget_exceeded,
        regressions,
        budget_exceeded,
    }
}

/// Human-friendly byte count.
pub fn human(bytes: f64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes;
    let mut u = 0;
    while v.abs() >= 1024.0 && u + 1 < units.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{v:.0} {}", units[u])
    } else {
        format!("{v:.2} {}", units[u])
    }
}

/// Text summary.
pub fn render_text(rep: &TrendReport) -> String {
    let mut s = format!(
        "{} builds, latest {}\n  {}\n",
        rep.builds,
        rep.latest.as_deref().unwrap_or("-"),
        rep.sparkline
    );
    for st in &rep.steps {
        s.push_str(&format!(
            "  step change at {}: {} -> {} ({:+.1}%)\n",
            st.at_build,
            human(st.before),
            human(st.after),
            st.delta_percent
        ));
    }
    for r in &rep.regressions {
        s.push_str(&format!(
            "  REGRESSION {}: {} vs median {} ({:+.1}%)\n",
            r.name,
            human(r.latest as f64),
            human(r.baseline),
            r.delta_percent
        ));
    }
    if rep.budget_exceeded {
        s.push_str("  BUDGET exceeded\n");
    }
    s.push_str(if rep.passed { "PASSED\n" } else { "FAILED\n" });
    s
}

/// Markdown report with a table of the last `limit` builds.
pub fn render_markdown(hist: &[Entry], rep: &TrendReport, limit: usize) -> String {
    let mut s = String::from("# Build size trend\n\n");
    s.push_str(&format!("`{}`\n\n", rep.sparkline));
    s.push_str("| build | date | total | Δ vs prev |\n|---|---|---:|---:|\n");
    let start = hist.len().saturating_sub(limit);
    for (i, e) in hist.iter().enumerate().skip(start) {
        let delta = if i == 0 {
            "-".to_string()
        } else {
            format!("{:+.1}%", pct(e.total as f64, hist[i - 1].total as f64))
        };
        s.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            e.build,
            if e.date.is_empty() { "-" } else { &e.date },
            human(e.total as f64),
            delta
        ));
    }
    if !rep.steps.is_empty() {
        s.push_str("\n## Step changes\n\n");
        for st in &rep.steps {
            s.push_str(&format!("- `{}`: {:+.1}%\n", st.at_build, st.delta_percent));
        }
    }
    if !rep.regressions.is_empty() {
        s.push_str("\n## Regressions\n\n");
        for r in &rep.regressions {
            s.push_str(&format!(
                "- **{}**: {} vs median {} ({:+.1}%)\n",
                r.name,
                human(r.latest as f64),
                human(r.baseline),
                r.delta_percent
            ));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(totals: &[u64]) -> Vec<Entry> {
        totals
            .iter()
            .enumerate()
            .map(|(i, &t)| Entry {
                build: format!("b{i}"),
                date: String::new(),
                total: t,
                components: BTreeMap::from([("audio".to_string(), t / 2)]),
            })
            .collect()
    }

    #[test]
    fn median_and_sparkline() {
        assert_eq!(median(&[3, 1, 2]), Some(2.0));
        assert_eq!(median(&[4, 1, 2, 3]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(sparkline(&[0, 7, 14]), "▁▅█");
        assert_eq!(sparkline(&[5, 5]), "▄▄");
    }

    #[test]
    fn detects_regression_but_ignores_outlier_baseline() {
        // a single historical spike does not move the median baseline
        let h = hist(&[100, 101, 400, 99, 100, 102]);
        let rep = check(&h, 5, 5.0, None);
        assert!(rep.passed, "{}", render_text(&rep));
        let h = hist(&[100, 101, 400, 99, 100, 120]);
        let rep = check(&h, 5, 5.0, None);
        assert!(!rep.passed);
        assert_eq!(rep.regressions.len(), 2, "total and component");
        assert!(!check(&hist(&[100, 100]), 5, 5.0, Some(50)).passed);
    }

    #[test]
    fn finds_step_change() {
        let h = hist(&[100, 100, 101, 100, 150, 151, 150, 152]);
        let steps = step_changes(&h, 3, 10.0);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].at_build, "b4");
        assert!(render_markdown(&h, &check(&h, 3, 10.0, None), 10).contains("| b7 |"));
    }
}
