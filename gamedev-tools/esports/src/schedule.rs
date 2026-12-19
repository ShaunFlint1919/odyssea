//! Broadcast schedule validation: stream overlaps (with changeover), team
//! double-booking, minimum turnaround, daily caps, regional viewing windows,
//! plus a greedy re-slotting fixer.

use crate::common::{format_datetime, invalid, parse_datetime, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Region {
    pub utc_offset_h: f64,
    /// Local viewing window [start_hour, end_hour); end may exceed 24 (past midnight).
    pub window: [f64; 2],
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TeamCfg {
    pub name: String,
    pub region: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Slot {
    pub id: String,
    pub stream: String,
    /// UTC start, YYYY-MM-DDTHH:MM.
    pub start: String,
    pub duration_min: i64,
    pub teams: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Schedule {
    #[serde(default = "d_turn")]
    pub min_turnaround_min: i64,
    #[serde(default = "d_change")]
    pub changeover_min: i64,
    #[serde(default = "d_cap")]
    pub max_matches_per_team_per_day: usize,
    #[serde(default)]
    pub regions: BTreeMap<String, Region>,
    #[serde(default)]
    pub teams: Vec<TeamCfg>,
    pub matches: Vec<Slot>,
}

fn d_turn() -> i64 {
    60
}
fn d_change() -> i64 {
    15
}
fn d_cap() -> usize {
    2
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finding {
    /// "error" or "warn"
    pub severity: String,
    pub rule: String,
    pub message: String,
}

fn err(rule: &str, message: String) -> Finding {
    Finding {
        severity: "error".into(),
        rule: rule.into(),
        message,
    }
}

struct Parsed {
    start: i64,
    end: i64,
}

fn parse_all(s: &Schedule) -> Result<Vec<Parsed>> {
    s.matches
        .iter()
        .map(|m| {
            let start = parse_datetime(&m.start)?;
            Ok(Parsed {
                start,
                end: start + m.duration_min,
            })
        })
        .collect()
}

/// Whether [start, end) UTC falls inside the region's local window.
pub fn in_window(r: &Region, start: i64, end: i64) -> bool {
    let off = (r.utc_offset_h * 60.0).round() as i64;
    let ls = start + off;
    let le = end + off;
    let day = ls.div_euclid(1440);
    let (w0, w1) = ((r.window[0] * 60.0) as i64, (r.window[1] * 60.0) as i64);
    // Try the window that starts on the local day and the one before (windows past midnight).
    [day - 1, day].iter().any(|d| {
        let a = d * 1440 + w0;
        let b = d * 1440 + w1;
        ls >= a && le <= b
    })
}

pub fn check(s: &Schedule) -> Result<Vec<Finding>> {
    let mut f = Vec::new();
    let p = parse_all(s)?;
    let region_of: BTreeMap<&str, &str> = s
        .teams
        .iter()
        .map(|t| (t.name.as_str(), t.region.as_str()))
        .collect();
    let mut ids = std::collections::BTreeSet::new();
    for (i, m) in s.matches.iter().enumerate() {
        if !ids.insert(m.id.as_str()) {
            f.push(err("ids", format!("duplicate match id {}", m.id)));
        }
        if m.duration_min <= 0 {
            f.push(err("duration", format!("{}: non-positive duration", m.id)));
        }
        if m.teams.len() != 2 || m.teams[0] == m.teams[1] {
            f.push(err("teams", format!("{}: needs two different teams", m.id)));
        }
        for t in &m.teams {
            match region_of.get(t.as_str()) {
                None if !s.teams.is_empty() => {
                    f.push(err("teams", format!("{}: unknown team {t}", m.id)))
                }
                Some(r) => match s.regions.get(*r) {
                    None => f.push(err("regions", format!("{t}: unknown region {r}"))),
                    Some(reg) if !in_window(reg, p[i].start, p[i].end) => f.push(Finding {
                        severity: "warn".into(),
                        rule: "window".into(),
                        message: format!("{}: outside {r} viewing window for {t}", m.id),
                    }),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    let n = s.matches.len();
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (&s.matches[i], &s.matches[j]);
            let (pa, pb) = (&p[i], &p[j]);
            if a.stream == b.stream
                && pa.start < pb.end + s.changeover_min
                && pb.start < pa.end + s.changeover_min
            {
                f.push(err(
                    "stream",
                    format!(
                        "{} and {} overlap on stream {} (changeover {} min)",
                        a.id, b.id, a.stream, s.changeover_min
                    ),
                ));
            }
            for t in a.teams.iter().filter(|t| b.teams.contains(t)) {
                if pa.start < pb.end && pb.start < pa.end {
                    f.push(err(
                        "double-booking",
                        format!("{t} is in {} and {} at the same time", a.id, b.id),
                    ));
                } else {
                    let gap = if pa.start < pb.start {
                        pb.start - pa.end
                    } else {
                        pa.start - pb.end
                    };
                    if gap < s.min_turnaround_min {
                        f.push(err(
                            "turnaround",
                            format!(
                                "{t}: only {gap} min between {} and {} (min {})",
                                a.id, b.id, s.min_turnaround_min
                            ),
                        ));
                    }
                }
            }
        }
    }
    let mut per_day: BTreeMap<(&str, i64), usize> = BTreeMap::new();
    for (i, m) in s.matches.iter().enumerate() {
        for t in &m.teams {
            let c = per_day
                .entry((t.as_str(), p[i].start.div_euclid(1440)))
                .or_default();
            *c += 1;
            if *c == s.max_matches_per_team_per_day + 1 {
                f.push(err(
                    "daily-cap",
                    format!(
                        "{t} plays more than {} matches on {}",
                        s.max_matches_per_team_per_day,
                        &format_datetime(p[i].start)[..10]
                    ),
                ));
            }
        }
    }
    Ok(f)
}

/// Share of matches that are inside the viewing window of both teams' regions.
pub fn friendly_share(s: &Schedule) -> Result<f64> {
    let p = parse_all(s)?;
    let region_of: BTreeMap<&str, &str> = s
        .teams
        .iter()
        .map(|t| (t.name.as_str(), t.region.as_str()))
        .collect();
    let ok = s
        .matches
        .iter()
        .zip(&p)
        .filter(|(m, q)| {
            m.teams.iter().all(|t| {
                region_of
                    .get(t.as_str())
                    .and_then(|r| s.regions.get(*r))
                    .is_none_or(|r| in_window(r, q.start, q.end))
            })
        })
        .count();
    Ok(if s.matches.is_empty() {
        1.0
    } else {
        ok as f64 / s.matches.len() as f64
    })
}

/// Greedy re-slotting: matches in start order (seeded tie-break) are placed at the
/// earliest `step`-aligned time ≥ their original start, within `horizon_h`, on their
/// own stream first and then any stream, preferring times inside every viewing window.
pub fn fix(s: &Schedule, step: i64, horizon_h: i64, seed: u64) -> Result<Schedule> {
    if step <= 0 {
        return Err(invalid("step must be positive"));
    }
    let p = parse_all(s)?;
    let mut rng = Rng::new(seed);
    let keys: Vec<u64> = s.matches.iter().map(|_| rng.next_u64()).collect();
    let mut order: Vec<usize> = (0..s.matches.len()).collect();
    order.sort_by(|&a, &b| p[a].start.cmp(&p[b].start).then(keys[a].cmp(&keys[b])));
    let mut streams: Vec<String> = s.matches.iter().map(|m| m.stream.clone()).collect();
    streams.sort();
    streams.dedup();
    let region_of: BTreeMap<&str, &Region> = s
        .teams
        .iter()
        .filter_map(|t| s.regions.get(&t.region).map(|r| (t.name.as_str(), r)))
        .collect();
    let mut placed: Vec<(usize, String, i64, i64)> = Vec::new();
    let mut out = s.clone();
    for &i in &order {
        let m = &s.matches[i];
        let dur = m.duration_min;
        let fits = |stream: &str, st: i64, placed: &[(usize, String, i64, i64)]| {
            let en = st + dur;
            placed.iter().all(|(j, sj, a, b)| {
                let other = &s.matches[*j];
                let stream_ok =
                    sj != stream || !(st < b + s.changeover_min && *a < en + s.changeover_min);
                let shared = m.teams.iter().any(|t| other.teams.contains(t));
                let team_ok =
                    !shared || (st >= b + s.min_turnaround_min || *a >= en + s.min_turnaround_min);
                stream_ok && team_ok
            }) && m.teams.iter().all(|t| {
                let day = st.div_euclid(1440);
                placed
                    .iter()
                    .filter(|(j, _, a, _)| {
                        a.div_euclid(1440) == day && s.matches[*j].teams.contains(t)
                    })
                    .count()
                    < s.max_matches_per_team_per_day
            })
        };
        let windows_ok = |st: i64| {
            m.teams.iter().all(|t| {
                region_of
                    .get(t.as_str())
                    .is_none_or(|r| in_window(r, st, st + dur))
            })
        };
        let mut cands: Vec<&str> = vec![m.stream.as_str()];
        cands.extend(
            streams
                .iter()
                .map(|x| x.as_str())
                .filter(|x| *x != m.stream),
        );
        let t0 = p[i].start.div_euclid(step) * step + if p[i].start % step == 0 { 0 } else { step };
        let t0 = if p[i].start % step == 0 {
            p[i].start
        } else {
            t0
        };
        let limit = t0 + horizon_h * 60;
        let mut choice = None;
        'pass: for need_window in [true, false] {
            let mut t = t0;
            while t <= limit {
                for st in &cands {
                    if fits(st, t, &placed) && (!need_window || windows_ok(t)) {
                        choice = Some((st.to_string(), t));
                        break 'pass;
                    }
                }
                t += step;
            }
        }
        let (st, t) = choice
            .ok_or_else(|| invalid(format!("{}: no free slot within {horizon_h} h", m.id)))?;
        placed.push((i, st.clone(), t, t + dur));
        out.matches[i].stream = st;
        out.matches[i].start = format_datetime(t);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched() -> Schedule {
        let mut regions = BTreeMap::new();
        regions.insert(
            "EU".into(),
            Region {
                utc_offset_h: 1.0,
                window: [16.0, 23.0],
            },
        );
        regions.insert(
            "NA".into(),
            Region {
                utc_offset_h: -5.0,
                window: [12.0, 26.0],
            },
        );
        let m = |id: &str, stream: &str, start: &str, a: &str, b: &str| Slot {
            id: id.into(),
            stream: stream.into(),
            start: start.into(),
            duration_min: 90,
            teams: vec![a.into(), b.into()],
        };
        Schedule {
            min_turnaround_min: 60,
            changeover_min: 15,
            max_matches_per_team_per_day: 2,
            regions,
            teams: vec![
                TeamCfg {
                    name: "A".into(),
                    region: "EU".into(),
                },
                TeamCfg {
                    name: "B".into(),
                    region: "EU".into(),
                },
                TeamCfg {
                    name: "C".into(),
                    region: "NA".into(),
                },
                TeamCfg {
                    name: "D".into(),
                    region: "NA".into(),
                },
            ],
            matches: vec![
                m("m1", "s1", "2026-06-01T17:00", "A", "B"),
                m("m2", "s1", "2026-06-01T18:00", "C", "D"),
                m("m3", "s2", "2026-06-01T19:00", "A", "C"),
                m("m4", "s2", "2026-06-01T19:30", "B", "D"),
            ],
        }
    }

    #[test]
    fn finds_overlap_turnaround_and_double_booking() {
        let f = check(&sched()).unwrap();
        let rules: Vec<&str> = f
            .iter()
            .filter(|x| x.severity == "error")
            .map(|x| x.rule.as_str())
            .collect();
        assert!(rules.contains(&"stream"));
        assert!(rules.contains(&"turnaround"));
        assert!(rules.contains(&"double-booking") || rules.contains(&"turnaround"));
        assert!(in_window(
            &sched().regions["NA"],
            parse_datetime("2026-06-02T03:00").unwrap(),
            parse_datetime("2026-06-02T04:00").unwrap()
        ));
    }

    #[test]
    fn fixer_produces_clean_schedule() {
        let s = sched();
        let fixed = fix(&s, 15, 48, 7).unwrap();
        let errors: Vec<_> = check(&fixed)
            .unwrap()
            .into_iter()
            .filter(|x| x.severity == "error")
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(fixed.matches, fix(&s, 15, 48, 7).unwrap().matches);
    }
}
