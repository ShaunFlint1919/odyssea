//! Player-report triage: Beta-posterior reporter reliability, per-match
//! evidence clustering (noisy-OR), sliding-window brigading detection and a
//! priority queue of accused players for human review.

use crate::common::{round_to, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reporter {
    /// Past reports confirmed by moderators.
    #[serde(default)]
    pub accurate: u32,
    /// Past reports rejected by moderators.
    #[serde(default)]
    pub false_reports: u32,
    #[serde(default)]
    pub account_age_days: f64,
    /// Clan / party / friend-group id, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub reporter: String,
    pub accused: String,
    pub match_id: String,
    /// Seconds.
    pub t: u64,
    pub category: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReportsFile {
    pub reporters: BTreeMap<String, Reporter>,
    pub reports: Vec<Report>,
    /// Ground truth from the generator (ignored by triage).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub truth: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageParams {
    pub brigade_window_s: u64,
    pub brigade_min: usize,
    /// Share of a burst from one group that marks it as brigading.
    pub brigade_group_share: f64,
    /// Mean reliability below which a burst is considered brigading.
    pub brigade_low_reliability: f64,
    /// Weight multiplier applied to reports inside a brigade.
    pub brigade_discount: f64,
    pub new_account_days: f64,
    pub severity: BTreeMap<String, f64>,
}

impl Default for TriageParams {
    fn default() -> Self {
        let severity = [
            ("cheating", 1.0),
            ("griefing", 0.6),
            ("toxicity", 0.4),
            ("other", 0.2),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        TriageParams {
            brigade_window_s: 600,
            brigade_min: 5,
            brigade_group_share: 0.6,
            brigade_low_reliability: 0.3,
            brigade_discount: 0.1,
            new_account_days: 3.0,
            severity,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Brigade {
    pub accused: String,
    pub start: u64,
    pub reports: usize,
    pub reason: String,
    pub reporters: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Case {
    pub accused: String,
    pub priority: f64,
    pub reports: usize,
    pub distinct_reporters: usize,
    pub matches: usize,
    pub top_category: String,
    pub brigaded_reports: usize,
}

pub fn reliability(r: Option<&Reporter>, p: &TriageParams) -> f64 {
    let Some(r) = r else { return 0.25 };
    let base = (r.accurate as f64 + 1.0) / (r.accurate as f64 + r.false_reports as f64 + 2.0);
    if r.account_age_days < p.new_account_days {
        base * 0.5
    } else {
        base
    }
}

pub fn triage(f: &ReportsFile, p: &TriageParams) -> (Vec<Case>, Vec<Brigade>) {
    let mut by_accused: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, r) in f.reports.iter().enumerate() {
        if r.reporter != r.accused {
            by_accused.entry(&r.accused).or_default().push(i);
        }
    }
    let mut brigades = Vec::new();
    let mut cases = Vec::new();
    for (accused, mut idx) in by_accused {
        idx.sort_by_key(|&i| f.reports[i].t);
        let mut in_brigade = vec![false; idx.len()];
        // Sliding window over the accused's reports.
        let mut lo = 0;
        for hi in 0..idx.len() {
            while f.reports[idx[hi]].t - f.reports[idx[lo]].t > p.brigade_window_s {
                lo += 1;
            }
            let win = &idx[lo..=hi];
            if win.len() < p.brigade_min
                || (hi + 1 < idx.len()
                    && f.reports[idx[hi + 1]].t - f.reports[idx[lo]].t <= p.brigade_window_s)
            {
                continue; // only evaluate maximal windows
            }
            let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
            let mut rel = 0.0;
            for &i in win {
                let rep = f.reporters.get(&f.reports[i].reporter);
                if let Some(g) = rep.and_then(|r| r.group.as_deref()) {
                    *groups.entry(g).or_default() += 1;
                }
                rel += reliability(rep, p);
            }
            let mean_rel = rel / win.len() as f64;
            let (top_group, top_n) = groups
                .iter()
                .max_by_key(|(_, n)| **n)
                .map(|(g, n)| (*g, *n))
                .unwrap_or(("", 0));
            let share = top_n as f64 / win.len() as f64;
            let reason = if share >= p.brigade_group_share {
                Some(format!(
                    "{:.0}% of reports from group '{top_group}'",
                    share * 100.0
                ))
            } else if mean_rel < p.brigade_low_reliability {
                Some(format!("mean reporter reliability {mean_rel:.2}"))
            } else {
                None
            };
            if let Some(reason) = reason {
                for k in lo..=hi {
                    in_brigade[k] = true;
                }
                let reporters: BTreeSet<String> =
                    win.iter().map(|&i| f.reports[i].reporter.clone()).collect();
                brigades.push(Brigade {
                    accused: accused.into(),
                    start: f.reports[win[0]].t,
                    reports: win.len(),
                    reason,
                    reporters: reporters.into_iter().collect(),
                });
            }
        }
        // Per-match noisy-OR, one vote per reporter per match.
        let mut per_match: BTreeMap<&str, BTreeMap<&str, f64>> = BTreeMap::new();
        let mut cat_weight: BTreeMap<&str, f64> = BTreeMap::new();
        for (k, &i) in idx.iter().enumerate() {
            let r = &f.reports[i];
            let mut w = reliability(f.reporters.get(&r.reporter), p);
            if in_brigade[k] {
                w *= p.brigade_discount;
            }
            let sev = p.severity.get(&r.category).copied().unwrap_or(0.2);
            *cat_weight.entry(&r.category).or_default() += w * sev;
            let slot = per_match
                .entry(&r.match_id)
                .or_default()
                .entry(&r.reporter)
                .or_insert(0.0);
            *slot = slot.max(w * sev);
        }
        let mut not_guilty = 1.0;
        for votes in per_match.values() {
            let p_match = 1.0 - votes.values().map(|w| 1.0 - 0.6 * w).product::<f64>();
            not_guilty *= 1.0 - p_match;
        }
        let top_category = cat_weight
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(c, _)| c.to_string())
            .unwrap_or_default();
        let reporters: BTreeSet<&str> = idx
            .iter()
            .map(|&i| f.reports[i].reporter.as_str())
            .collect();
        cases.push(Case {
            accused: accused.into(),
            priority: round_to(100.0 * (1.0 - not_guilty), 2),
            reports: idx.len(),
            distinct_reporters: reporters.len(),
            matches: per_match.len(),
            top_category,
            brigaded_reports: in_brigade.iter().filter(|&&b| b).count(),
        });
    }
    cases.sort_by(|a, b| {
        b.priority
            .total_cmp(&a.priority)
            .then_with(|| a.accused.cmp(&b.accused))
    });
    (cases, brigades)
}

// ---------------------------------------------------------------- generator

pub fn generate(
    seed: u64,
    players: usize,
    matches: usize,
    cheaters: usize,
    brigade: bool,
) -> ReportsFile {
    let mut rng = Rng::new(seed);
    let mut f = ReportsFile::default();
    let ids: Vec<String> = (0..players).map(|i| format!("u{:04}", i + 1)).collect();
    for id in &ids {
        let total = rng.below(20) as u32;
        let acc = (total as f64 * rng.range(0.3, 0.9)) as u32;
        let group = rng.chance(0.3).then(|| format!("g{}", rng.below(40)));
        f.reporters.insert(
            id.clone(),
            Reporter {
                accurate: acc,
                false_reports: total - acc,
                account_age_days: rng.range(1.0, 900.0),
                group,
            },
        );
    }
    let cheat: BTreeSet<usize> = (0..cheaters).map(|i| i * 7 % players).collect();
    for &c in &cheat {
        f.truth.insert(ids[c].clone(), "cheater".into());
    }
    let cats = ["toxicity", "griefing", "other", "cheating"];
    for m in 0..matches {
        let t0 = m as u64 * 1800;
        let mut lobby: Vec<usize> = (0..10)
            .map(|_| rng.below(players as u64) as usize)
            .collect();
        if m % 3 == 0 && !cheat.is_empty() {
            let c: Vec<usize> = cheat.iter().copied().collect();
            lobby[0] = c[m / 3 % c.len()];
        }
        let mid = format!("m{m:04}");
        for &a in &lobby {
            let is_cheater = cheat.contains(&a);
            for &r in &lobby {
                if r == a {
                    continue;
                }
                let p = if is_cheater { 0.35 } else { 0.006 };
                if rng.chance(p) {
                    let category = if is_cheater {
                        "cheating"
                    } else {
                        cats[rng.below(4) as usize]
                    };
                    f.reports.push(Report {
                        reporter: ids[r].clone(),
                        accused: ids[a].clone(),
                        match_id: mid.clone(),
                        t: t0 + 600 + rng.below(1200),
                        category: category.into(),
                    });
                }
            }
        }
    }
    if brigade {
        let victim = ids[players - 1].clone();
        f.truth.insert(victim.clone(), "brigade_victim".into());
        let t0 = matches as u64 * 1800 + 100;
        for k in 0..8 {
            let id = format!("clan{k:02}");
            f.reporters.insert(
                id.clone(),
                Reporter {
                    accurate: 0,
                    false_reports: 3,
                    account_age_days: 1.0,
                    group: Some("raiders".into()),
                },
            );
            f.reports.push(Report {
                reporter: id,
                accused: victim.clone(),
                match_id: format!("m{:04}", matches),
                t: t0 + k * 30,
                category: "cheating".into(),
            });
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cheaters_rank_first_and_brigade_is_discounted() {
        let f = generate(4, 300, 400, 3, true);
        let (cases, brigades) = triage(&f, &TriageParams::default());
        let top3: BTreeSet<&str> = cases.iter().take(3).map(|c| c.accused.as_str()).collect();
        let cheaters: BTreeSet<&str> = f
            .truth
            .iter()
            .filter(|(_, v)| *v == "cheater")
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(top3, cheaters);
        assert_eq!(brigades.len(), 1);
        assert_eq!(brigades[0].accused, "u0300");
        let victim = cases.iter().position(|c| c.accused == "u0300").unwrap();
        assert!(victim > 3);
    }

    #[test]
    fn reliability_is_beta_mean() {
        let p = TriageParams::default();
        let r = Reporter {
            accurate: 8,
            false_reports: 0,
            account_age_days: 100.0,
            group: None,
        };
        assert!((reliability(Some(&r), &p) - 0.9).abs() < 1e-12);
        let young = Reporter {
            account_age_days: 1.0,
            ..r
        };
        assert!((reliability(Some(&young), &p) - 0.45).abs() < 1e-12);
    }

    #[test]
    fn duplicate_reports_in_one_match_count_once() {
        let mut f = ReportsFile::default();
        f.reporters.insert(
            "a".into(),
            Reporter {
                accurate: 10,
                ..Default::default()
            },
        );
        for t in 0..3 {
            f.reports.push(Report {
                reporter: "a".into(),
                accused: "x".into(),
                match_id: "m".into(),
                t,
                category: "cheating".into(),
            });
        }
        let (c1, _) = triage(&f, &TriageParams::default());
        f.reports.truncate(1);
        let (c2, _) = triage(&f, &TriageParams::default());
        assert_eq!(c1[0].priority, c2[0].priority);
    }
}
