//! Cohort retention (classic "Day N" retention by install day), monetization
//! KPIs (ARPDAU, ARPPU, payer conversion) and session statistics.

use crate::common::{
    bootstrap_ci, format_day, mean, median, Error, FxHashMap, FxHashSet, Result, Rng,
};
use crate::events::Event;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct RetentionParams {
    pub days: Vec<u32>,
    /// Event that counts as "active"; None = any event.
    pub activity_event: Option<String>,
    pub revenue_event: String,
    pub revenue_field: String,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CohortRow {
    pub install_day: String,
    pub users: usize,
    /// One entry per requested day; None when the cohort is not yet old enough.
    pub retention: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DayKpi {
    pub day: String,
    pub dau: usize,
    pub revenue: f64,
    pub arpdau: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionStats {
    pub sessions: usize,
    pub mean_secs: f64,
    pub median_secs: f64,
    pub sessions_per_dau: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RetentionReport {
    pub days: Vec<u32>,
    pub cohorts: Vec<CohortRow>,
    /// Weighted overall retention per requested day (eligible cohorts only).
    pub overall: Vec<Option<f64>>,
    /// 95% bootstrap CI of the first requested day's retention.
    pub first_day_ci: Option<(f64, f64)>,
    pub daily: Vec<DayKpi>,
    pub mean_arpdau: f64,
    pub total_revenue: f64,
    pub payers: usize,
    pub users: usize,
    pub payer_conversion: f64,
    pub arppu: f64,
    pub sessions: SessionStats,
}

pub fn analyze(events: &[Event], p: &RetentionParams) -> Result<RetentionReport> {
    if events.is_empty() {
        return Err(Error::Invalid("event stream is empty".into()));
    }
    if p.days.is_empty() {
        return Err(Error::Invalid("no retention days requested".into()));
    }
    let day_of = |ts: i64| ts.div_euclid(86_400);
    let last_day = events.iter().map(|e| day_of(e.ts)).max().unwrap_or(0);

    // `install` is ordered: its iteration order feeds the cohort user order and so the
    // seeded bootstrap CI, which must be identical across runs. Other maps are lookup-only.
    let mut install: BTreeMap<&str, i64> = BTreeMap::new();
    let mut active: FxHashMap<&str, BTreeSet<i64>> = FxHashMap::default();
    let mut dau: BTreeMap<i64, FxHashSet<&str>> = BTreeMap::new();
    let mut revenue: BTreeMap<i64, f64> = BTreeMap::new();
    let mut user_rev: FxHashMap<&str, f64> = FxHashMap::default();
    let mut durations = Vec::new();
    let mut session_count = 0usize;

    for e in events {
        let d = day_of(e.ts);
        let inst = install.entry(&e.user_id).or_insert(d);
        if e.event == "install" || d < *inst {
            *inst = (*inst).min(d);
        }
        if p.activity_event.as_deref().is_none_or(|a| a == e.event) {
            active.entry(&e.user_id).or_default().insert(d);
            dau.entry(d).or_default().insert(&e.user_id);
        }
        if e.event == p.revenue_event {
            let amt = e.num(&p.revenue_field).unwrap_or(0.0);
            *revenue.entry(d).or_default() += amt;
            *user_rev.entry(&e.user_id).or_default() += amt;
        }
        if e.event == "session_start" {
            session_count += 1;
        }
        if e.event == "session_end" {
            if let Some(s) = e.num("duration_s") {
                durations.push(s);
            }
        }
    }

    // cohorts
    let mut cohorts: BTreeMap<i64, Vec<&str>> = BTreeMap::new();
    for (u, d) in &install {
        cohorts.entry(*d).or_default().push(u);
    }
    let n_days = p.days.len();
    let mut num = vec![0usize; n_days];
    let mut den = vec![0usize; n_days];
    let mut first_flags: Vec<f64> = Vec::new();
    let mut rows = Vec::new();
    for (day, users) in &cohorts {
        let mut retention = Vec::with_capacity(n_days);
        for (k, dn) in p.days.iter().enumerate() {
            let target = day + *dn as i64;
            if target > last_day {
                retention.push(None);
                continue;
            }
            let kept = users
                .iter()
                .filter(|u| active.get(*u).is_some_and(|s| s.contains(&target)))
                .count();
            if k == 0 {
                first_flags.extend(users.iter().map(|u| {
                    if active.get(*u).is_some_and(|s| s.contains(&target)) {
                        1.0
                    } else {
                        0.0
                    }
                }));
            }
            num[k] += kept;
            den[k] += users.len();
            retention.push(Some(kept as f64 / users.len() as f64));
        }
        rows.push(CohortRow {
            install_day: format_day(*day),
            users: users.len(),
            retention,
        });
    }
    let overall = (0..n_days)
        .map(|k| (den[k] > 0).then(|| num[k] as f64 / den[k] as f64))
        .collect();
    let mut rng = Rng::new(p.seed);
    let first_day_ci =
        (!first_flags.is_empty()).then(|| bootstrap_ci(&first_flags, mean, 500, 0.05, &mut rng));

    let daily: Vec<DayKpi> = dau
        .iter()
        .map(|(d, users)| {
            let r = revenue.get(d).copied().unwrap_or(0.0);
            DayKpi {
                day: format_day(*d),
                dau: users.len(),
                revenue: r,
                arpdau: r / users.len().max(1) as f64,
            }
        })
        .collect();
    let total_revenue: f64 = revenue.values().sum();
    let payers = user_rev.values().filter(|r| **r > 0.0).count();
    let users = install.len();
    let dau_sum: usize = daily.iter().map(|d| d.dau).sum();
    Ok(RetentionReport {
        days: p.days.clone(),
        cohorts: rows,
        overall,
        first_day_ci,
        mean_arpdau: mean(&daily.iter().map(|d| d.arpdau).collect::<Vec<_>>()),
        daily,
        total_revenue,
        payers,
        users,
        payer_conversion: payers as f64 / users.max(1) as f64,
        arppu: if payers == 0 {
            0.0
        } else {
            total_revenue / payers as f64
        },
        sessions: SessionStats {
            sessions: session_count,
            mean_secs: if durations.is_empty() {
                0.0
            } else {
                mean(&durations)
            },
            median_secs: if durations.is_empty() {
                0.0
            } else {
                median(&durations)
            },
            sessions_per_dau: session_count as f64 / dau_sum.max(1) as f64,
        },
    })
}

/// Check minimum retention targets given as (day, min_rate).
pub fn check(report: &RetentionReport, mins: &[(u32, f64)]) -> Vec<String> {
    let mut f = Vec::new();
    for (day, min) in mins {
        match report.days.iter().position(|d| d == day) {
            None => f.push(format!("D{day} was not computed (add it to --days)")),
            Some(k) => match report.overall[k] {
                None => f.push(format!("D{day}: no cohort is old enough to measure it")),
                Some(r) if r < *min => f.push(format!("D{day} retention {r:.4} < required {min}")),
                _ => {}
            },
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(u: &str, e: &str, day: i64) -> Event {
        Event {
            user_id: u.into(),
            event: e.into(),
            ts: day * 86_400 + 100,
            props: Default::default(),
        }
    }

    fn params() -> RetentionParams {
        RetentionParams {
            days: vec![1, 2],
            activity_event: None,
            revenue_event: "purchase".into(),
            revenue_field: "amount_usd".into(),
            seed: 1,
        }
    }

    #[test]
    fn day_n_retention() {
        let events = vec![
            ev("a", "install", 10),
            ev("a", "session_start", 11),
            ev("b", "install", 10),
            ev("b", "session_start", 12),
            ev("c", "install", 11),
        ];
        let r = analyze(&events, &params()).unwrap();
        assert_eq!(r.cohorts.len(), 2);
        assert_eq!(r.cohorts[0].retention, vec![Some(0.5), Some(0.5)]);
        assert_eq!(r.cohorts[1].retention[1], None); // day 13 not observed
        assert_eq!(r.overall[0], Some(1.0 / 3.0));
        assert_eq!(check(&r, &[(1, 0.5)]).len(), 1);
    }

    #[test]
    fn revenue_kpis() {
        let mut p = ev("a", "purchase", 1);
        p.props.insert("amount_usd".into(), serde_json::json!(5.0));
        let events = vec![ev("a", "install", 1), p, ev("b", "install", 1)];
        let r = analyze(&events, &params()).unwrap();
        assert_eq!(r.payers, 1);
        assert!((r.daily[0].arpdau - 2.5).abs() < 1e-12);
        assert!((r.arppu - 5.0).abs() < 1e-12);
    }
}
