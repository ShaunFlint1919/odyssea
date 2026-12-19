//! Spectator / broadcast delay planning and anti-ghosting checks.
//!
//! Every event is private to its team until it becomes public in-game
//! (`public_at`) or stops being actionable (its kind's window, or the end of
//! the round). A feed that shows the event to spectators at `t + delay`
//! leaks it if that is earlier than the moment the information is harmless.

use crate::common::{invalid, round, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Feed {
    pub name: String,
    pub delay_s: f64,
    /// Event kinds this feed shows; "*" means everything.
    #[serde(default = "all")]
    pub shows: Vec<String>,
}

fn all() -> Vec<String> {
    vec!["*".into()]
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct KindCfg {
    /// Seconds the information stays actionable for the opponents.
    #[serde(default)]
    pub window_s: Option<f64>,
    /// Actionable until the end of the current round.
    #[serde(default)]
    pub until_round_end: bool,
    /// Always public (score, kill feed visible in-game, ...).
    #[serde(default)]
    pub public: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Event {
    pub t: f64,
    pub kind: String,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub public_at: Option<f64>,
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Log {
    pub feeds: Vec<Feed>,
    pub kinds: BTreeMap<String, KindCfg>,
    pub events: Vec<Event>,
    /// Event kind that marks a round end.
    #[serde(default = "round_end")]
    pub round_end_kind: String,
}

fn round_end() -> String {
    "round_end".into()
}

#[derive(Debug, Clone, Serialize)]
pub struct Leak {
    pub feed: String,
    pub event: String,
    pub kind: String,
    pub team: String,
    pub shown_at: f64,
    pub harmless_at: f64,
    pub early_by_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeedPlan {
    pub feed: String,
    pub delay_s: f64,
    pub required_delay_s: f64,
    pub leaks: usize,
    pub worst_event: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub feeds: Vec<FeedPlan>,
    pub leaks: Vec<Leak>,
    pub issues: Vec<String>,
    pub recommended_global_delay_s: f64,
}

fn shows(f: &Feed, kind: &str) -> bool {
    f.shows.iter().any(|s| s == "*" || s == kind)
}

/// Moment the information in event `i` stops being sensitive (None = never private).
fn harmless_at(log: &Log, i: usize, round_ends: &[f64]) -> Option<f64> {
    let e = &log.events[i];
    let k = log.kinds.get(&e.kind)?;
    if k.public || e.team.is_none() {
        return None;
    }
    let mut until = f64::INFINITY;
    if let Some(w) = k.window_s {
        until = until.min(e.t + w);
    }
    if k.until_round_end {
        // First round end at or after the event (end of match if none).
        let re = round_ends.iter().copied().find(|&r| r >= e.t);
        until = until.min(re.unwrap_or(f64::INFINITY));
    }
    if let Some(p) = e.public_at {
        until = until.min(p);
    }
    if until.is_infinite() {
        // No window and never revealed: sensitive until the end of the match.
        until = log.events.last().map(|x| x.t).unwrap_or(e.t).max(e.t);
    }
    Some(until)
}

/// Checks every feed; `override_delay` replaces all feed delays (what-if planning).
pub fn analyse(log: &Log, override_delay: Option<f64>, granularity: f64) -> Result<Analysis> {
    if log.feeds.is_empty() {
        return Err(invalid("no feeds"));
    }
    let mut issues = Vec::new();
    for w in log.events.windows(2) {
        if w[1].t < w[0].t {
            issues.push(format!("events out of order at t={}", w[1].t));
        }
    }
    for (i, e) in log.events.iter().enumerate() {
        if e.kind != log.round_end_kind && !log.kinds.contains_key(&e.kind) {
            issues.push(format!("event {} has unknown kind {:?}", i + 1, e.kind));
        }
        if e.public_at.is_some_and(|p| p < e.t) {
            issues.push(format!("event {}: public_at before the event", i + 1));
        }
    }
    let round_ends: Vec<f64> = log
        .events
        .iter()
        .filter(|e| e.kind == log.round_end_kind)
        .map(|e| e.t)
        .collect();
    let harmless: Vec<Option<f64>> = (0..log.events.len())
        .map(|i| harmless_at(log, i, &round_ends))
        .collect();
    let gran = if granularity > 0.0 { granularity } else { 1.0 };
    let mut leaks = Vec::new();
    let mut plans = Vec::new();
    for f in &log.feeds {
        let delay = override_delay.unwrap_or(f.delay_s);
        let mut need: f64 = 0.0;
        let mut worst = None;
        let mut count = 0;
        for (i, e) in log.events.iter().enumerate() {
            let Some(h) = harmless[i] else { continue };
            if !shows(f, &e.kind) {
                continue;
            }
            let label = e.id.clone().unwrap_or_else(|| format!("#{}", i + 1));
            if h - e.t > need {
                need = h - e.t;
                worst = Some(label.clone());
            }
            let shown = e.t + delay;
            if shown < h - 1e-9 {
                count += 1;
                leaks.push(Leak {
                    feed: f.name.clone(),
                    event: label,
                    kind: e.kind.clone(),
                    team: e.team.clone().unwrap_or_default(),
                    shown_at: round(shown, 3),
                    harmless_at: round(h, 3),
                    early_by_s: round(h - shown, 3),
                });
            }
        }
        plans.push(FeedPlan {
            feed: f.name.clone(),
            delay_s: delay,
            required_delay_s: ((need - 1e-9) / gran).ceil().max(0.0) * gran,
            leaks: count,
            worst_event: worst,
        });
    }
    let rec = plans.iter().map(|p| p.required_delay_s).fold(0.0, f64::max);
    Ok(Analysis {
        feeds: plans,
        leaks,
        issues,
        recommended_global_delay_s: rec,
    })
}

/// Synthetic match log: `rounds` rounds of ~`round_s` seconds with position,
/// economy, ability and strategy events for two teams.
pub fn generate(rounds: usize, round_s: f64, seed: u64) -> Log {
    let mut rng = Rng::new(seed);
    let teams = ["Garnet", "Indigo"];
    let mut events = Vec::new();
    let mut t0 = 0.0;
    let mut id = 0;
    for _ in 0..rounds {
        let len = round_s * (0.7 + 0.6 * rng.next_f64());
        let mut evs: Vec<Event> = Vec::new();
        for team in teams {
            evs.push(Event {
                t: t0 + 1.0,
                kind: "economy".into(),
                team: Some(team.into()),
                public_at: None,
                id: None,
            });
            evs.push(Event {
                t: t0 + 2.0 + 10.0 * rng.next_f64(),
                kind: "strategy".into(),
                team: Some(team.into()),
                public_at: None,
                id: None,
            });
            let n = 4 + rng.below(6);
            for _ in 0..n {
                let t = t0 + len * rng.next_f64();
                let spotted = (rng.next_f64() < 0.4).then(|| t + 20.0 * rng.next_f64());
                evs.push(Event {
                    t,
                    kind: if rng.next_f64() < 0.7 {
                        "position"
                    } else {
                        "ability"
                    }
                    .into(),
                    team: Some(team.into()),
                    public_at: spotted,
                    id: None,
                });
            }
        }
        let kills = 3 + rng.below(5);
        for _ in 0..kills {
            evs.push(Event {
                t: t0 + len * rng.next_f64(),
                kind: "kill".into(),
                team: Some(teams[rng.below(2)].into()),
                public_at: None,
                id: None,
            });
        }
        evs.sort_by(|a, b| a.t.total_cmp(&b.t));
        evs.push(Event {
            t: t0 + len,
            kind: "round_end".into(),
            team: None,
            public_at: None,
            id: None,
        });
        for mut e in evs {
            id += 1;
            e.t = round(e.t, 2);
            e.public_at = e.public_at.map(|p| round(p, 2));
            e.id = Some(format!("ev{id:04}"));
            events.push(e);
        }
        t0 += len + 15.0;
    }
    let mut kinds = BTreeMap::new();
    let k = |w: Option<f64>, r: bool, p: bool| KindCfg {
        window_s: w,
        until_round_end: r,
        public: p,
    };
    kinds.insert("position".into(), k(Some(30.0), true, false));
    kinds.insert("ability".into(), k(Some(45.0), true, false));
    kinds.insert("economy".into(), k(None, true, false));
    kinds.insert("strategy".into(), k(None, true, false));
    kinds.insert("kill".into(), k(None, false, true));
    Log {
        feeds: vec![
            Feed {
                name: "main".into(),
                delay_s: 120.0,
                shows: all(),
            },
            Feed {
                name: "minimap-overlay".into(),
                delay_s: 30.0,
                shows: vec!["position".into(), "kill".into()],
            },
        ],
        kinds,
        events,
        round_end_kind: round_end(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Log {
        let mut kinds = BTreeMap::new();
        kinds.insert(
            "pos".into(),
            KindCfg {
                window_s: Some(30.0),
                until_round_end: false,
                public: false,
            },
        );
        kinds.insert(
            "plan".into(),
            KindCfg {
                window_s: None,
                until_round_end: true,
                public: false,
            },
        );
        let ev = |t: f64, kind: &str, p: Option<f64>| Event {
            t,
            kind: kind.into(),
            team: Some("A".into()),
            public_at: p,
            id: None,
        };
        Log {
            feeds: vec![Feed {
                name: "f".into(),
                delay_s: 20.0,
                shows: all(),
            }],
            kinds,
            events: vec![
                ev(0.0, "plan", None),
                ev(10.0, "pos", None),
                ev(20.0, "pos", Some(25.0)),
                Event {
                    t: 60.0,
                    kind: "round_end".into(),
                    team: None,
                    public_at: None,
                    id: None,
                },
            ],
            round_end_kind: "round_end".into(),
        }
    }

    #[test]
    fn required_delay_and_leaks() {
        let a = analyse(&tiny(), None, 5.0).unwrap();
        // plan: sensitive until the round end at 60 -> needs 60 s; pos #2 needs 30 s.
        assert_eq!(a.feeds[0].required_delay_s, 60.0);
        assert_eq!(a.leaks.len(), 2);
        let b = analyse(&tiny(), Some(60.0), 5.0).unwrap();
        assert!(b.leaks.is_empty());
    }

    #[test]
    fn generated_logs_are_ordered_and_plannable() {
        let log = generate(6, 90.0, 3);
        let a = analyse(&log, None, 5.0).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        let safe = analyse(&log, Some(a.recommended_global_delay_s), 5.0).unwrap();
        assert!(safe.leaks.is_empty());
        assert!(a.feeds[1].required_delay_s <= a.feeds[0].required_delay_s);
    }
}
