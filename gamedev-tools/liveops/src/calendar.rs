//! Live-event calendar checker: exclusive-group overlaps, per-day reward
//! currency floods, coverage gaps, maintenance-window conflicts and timezone
//! rollover hazards (events that end just past local midnight in a region).

use crate::common::{format_day, format_ts, parse_iso8601, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
pub struct CalEvent {
    pub id: String,
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub exclusive_group: Option<String>,
    /// Runs at the same local wall-clock time in every region (rolling start).
    #[serde(default)]
    pub local_time: bool,
    #[serde(default)]
    pub rewards: BTreeMap<String, f64>,
    #[serde(default)]
    pub allow_maintenance: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Maintenance {
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CalendarConfig {
    pub horizon_start: String,
    pub horizon_end: String,
    #[serde(default = "default_gap")]
    pub max_gap_hours: f64,
    #[serde(default = "default_guard")]
    pub rollover_guard_minutes: i64,
    /// Region name -> UTC offset in minutes.
    #[serde(default)]
    pub regions: BTreeMap<String, i64>,
    #[serde(default)]
    pub daily_caps: BTreeMap<String, f64>,
    #[serde(default)]
    pub events: Vec<CalEvent>,
    #[serde(default)]
    pub maintenance: Vec<Maintenance>,
}

fn default_gap() -> f64 {
    48.0
}
fn default_guard() -> i64 {
    60
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalendarReport {
    pub events: usize,
    pub findings: Vec<Finding>,
    /// Prorated reward totals per UTC day and currency.
    pub daily_rewards: BTreeMap<String, BTreeMap<String, f64>>,
    pub coverage: f64,
}

impl CalendarReport {
    pub fn errors(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == "error")
            .count()
    }
}

struct Window<'a> {
    ev: &'a CalEvent,
    /// Effective UTC window (widened for local-time events).
    lo: i64,
    hi: i64,
    /// Nominal UTC start/end as written.
    start: i64,
    end: i64,
}

pub fn check(cfg: &CalendarConfig) -> Result<CalendarReport> {
    let h0 = parse_iso8601(&cfg.horizon_start)?;
    let h1 = parse_iso8601(&cfg.horizon_end)?;
    if h1 <= h0 {
        return Err(Error::Invalid(
            "horizon_end must be after horizon_start".into(),
        ));
    }
    let max_off = cfg.regions.values().copied().max().unwrap_or(0) * 60;
    let min_off = cfg.regions.values().copied().min().unwrap_or(0) * 60;
    let mut findings = Vec::new();
    let mut push = |sev: &str, kind: &str, detail: String| {
        findings.push(Finding {
            severity: sev.into(),
            kind: kind.into(),
            detail,
        })
    };

    let mut wins = Vec::new();
    for ev in &cfg.events {
        let (start, end) = (parse_iso8601(&ev.start)?, parse_iso8601(&ev.end)?);
        if end <= start {
            push(
                "error",
                "invalid",
                format!("event '{}' ends before it starts", ev.id),
            );
            continue;
        }
        let (lo, hi) = if ev.local_time {
            (start - max_off, end - min_off)
        } else {
            (start, end)
        };
        wins.push(Window {
            ev,
            lo,
            hi,
            start,
            end,
        });
    }
    wins.sort_by_key(|w| (w.lo, w.hi));

    // 1. exclusive overlaps
    for (i, a) in wins.iter().enumerate() {
        for b in &wins[i + 1..] {
            if b.lo >= a.hi {
                break;
            }
            if let (Some(ga), Some(gb)) = (&a.ev.exclusive_group, &b.ev.exclusive_group) {
                if ga == gb {
                    push(
                        "error",
                        "exclusive_overlap",
                        format!(
                            "'{}' and '{}' (group '{ga}') overlap {} .. {}",
                            a.ev.id,
                            b.ev.id,
                            format_ts(b.lo),
                            format_ts(a.hi.min(b.hi))
                        ),
                    );
                }
            }
        }
    }

    // 2. reward floods, prorated by the fraction of the event inside each UTC day
    let mut daily: BTreeMap<i64, BTreeMap<String, f64>> = BTreeMap::new();
    for w in &wins {
        let dur = (w.end - w.start) as f64;
        let mut day = w.start.div_euclid(86_400);
        while day * 86_400 < w.end {
            let overlap = (w.end.min((day + 1) * 86_400) - w.start.max(day * 86_400)) as f64;
            for (cur, amt) in &w.ev.rewards {
                *daily
                    .entry(day)
                    .or_default()
                    .entry(cur.clone())
                    .or_default() += amt * overlap / dur;
            }
            day += 1;
        }
    }
    for (day, totals) in &daily {
        for (cur, amt) in totals {
            if let Some(cap) = cfg.daily_caps.get(cur) {
                if *amt > *cap + 1e-9 {
                    push(
                        "error",
                        "reward_flood",
                        format!(
                            "{}: {amt:.0} {cur} granted > daily cap {cap}",
                            format_day(*day)
                        ),
                    );
                }
            }
        }
    }

    // 3. gaps in coverage within the horizon
    let mut covered = 0i64;
    let mut cursor = h0;
    for w in &wins {
        let (lo, hi) = (w.lo.max(h0), w.hi.min(h1));
        if hi <= lo {
            continue;
        }
        if lo > cursor {
            let gap_h = (lo - cursor) as f64 / 3600.0;
            if gap_h > cfg.max_gap_hours {
                push(
                    "error",
                    "gap",
                    format!(
                        "no event for {gap_h:.1}h: {} .. {}",
                        format_ts(cursor),
                        format_ts(lo)
                    ),
                );
            }
        }
        if hi > cursor {
            covered += hi - lo.max(cursor);
            cursor = hi;
        }
    }
    if h1 > cursor {
        let gap_h = (h1 - cursor) as f64 / 3600.0;
        if gap_h > cfg.max_gap_hours {
            push(
                "error",
                "gap",
                format!(
                    "no event for {gap_h:.1}h: {} .. {}",
                    format_ts(cursor),
                    format_ts(h1)
                ),
            );
        }
    }

    // 4. maintenance conflicts
    for m in &cfg.maintenance {
        let (ms, me) = (parse_iso8601(&m.start)?, parse_iso8601(&m.end)?);
        for w in &wins {
            if ms >= w.hi || me <= w.lo {
                continue;
            }
            let at_boundary = (ms..me).contains(&w.start) || (ms..me).contains(&(w.end - 1));
            if at_boundary {
                push(
                    "error",
                    "maintenance",
                    format!(
                        "maintenance {} .. {} ({}) covers start/end of '{}'",
                        format_ts(ms),
                        format_ts(me),
                        m.note,
                        w.ev.id
                    ),
                );
            } else if !w.ev.allow_maintenance {
                push(
                    "error",
                    "maintenance",
                    format!(
                        "maintenance {} .. {} ({}) falls inside '{}' which disallows downtime",
                        format_ts(ms),
                        format_ts(me),
                        m.note,
                        w.ev.id
                    ),
                );
            }
        }
    }

    // 5. timezone rollover hazards for globally-timed events
    let guard = cfg.rollover_guard_minutes * 60;
    for w in wins.iter().filter(|w| !w.ev.local_time) {
        for (region, off) in &cfg.regions {
            let local_end = (w.end + off * 60).rem_euclid(86_400);
            if local_end > 0 && local_end <= guard {
                push(
                    "warning",
                    "rollover",
                    format!("'{}' ends {} min after local midnight in {region}: players there get a partial extra daily reset", w.ev.id, local_end / 60),
                );
            }
        }
    }

    let coverage = covered as f64 / (h1 - h0) as f64;
    let daily_rewards = daily.into_iter().map(|(d, m)| (format_day(d), m)).collect();
    Ok(CalendarReport {
        events: cfg.events.len(),
        findings,
        daily_rewards,
        coverage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
horizon_start = "2027-01-01T00:00:00Z"
horizon_end = "2027-01-08T00:00:00Z"
max_gap_hours = 24
regions = { eu = 60, jp = 540, na = -480 }
daily_caps = { gems = 500 }
[[events]]
id = "a"
start = "2027-01-01T00:00:00Z"
end = "2027-01-05T00:00:00Z"
exclusive_group = "banner"
rewards = { gems = 1200 }
[[events]]
id = "b"
start = "2027-01-05T00:00:00Z"
end = "2027-01-08T00:00:00Z"
exclusive_group = "banner"
rewards = { gems = 900 }
"#;

    #[test]
    fn clean_calendar_passes() {
        let cfg: CalendarConfig = toml::from_str(BASE).unwrap();
        let r = check(&cfg).unwrap();
        assert_eq!(r.errors(), 0, "{:?}", r.findings);
        assert!((r.coverage - 1.0).abs() < 1e-12);
        assert!((r.daily_rewards["2027-01-01"]["gems"] - 300.0).abs() < 1e-9);
    }

    #[test]
    fn local_time_overlap_flood_gap_and_maintenance() {
        let text = BASE
            .replace(
                "end = \"2027-01-05T00:00:00Z\"",
                "end = \"2027-01-05T00:00:00Z\"\nlocal_time = true",
            )
            .replace("rewards = { gems = 900 }", "rewards = { gems = 3000 }")
            .replace(
                "2027-01-08T00:00:00Z\"\nexclusive",
                "2027-01-06T00:00:00Z\"\nexclusive",
            )
            + "[[maintenance]]\nstart = \"2027-01-05T23:00:00Z\"\nend = \"2027-01-06T01:00:00Z\"\n";
        let cfg: CalendarConfig = toml::from_str(&text).unwrap();
        let r = check(&cfg).unwrap();
        let kinds: Vec<&str> = r.findings.iter().map(|f| f.kind.as_str()).collect();
        for k in ["exclusive_overlap", "reward_flood", "gap", "maintenance"] {
            assert!(kinds.contains(&k), "missing {k}: {kinds:?}");
        }
    }

    #[test]
    fn rollover_warning() {
        let text = BASE.replace(
            "end = \"2027-01-05T00:00:00Z\"",
            "end = \"2027-01-04T15:30:00Z\"",
        );
        let cfg: CalendarConfig = toml::from_str(&text).unwrap();
        let r = check(&cfg).unwrap();
        // 15:30Z = 00:30 in jp (+9)
        assert!(r
            .findings
            .iter()
            .any(|f| f.kind == "rollover" && f.detail.contains("jp")));
    }
}
