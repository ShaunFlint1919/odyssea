//! Replay timeline indexing: replays an event stream through a win-probability
//! model, clusters kills into fights, detects highlights (multi-kills, team
//! wipes, clutches, win-probability swings, comebacks) and emits chapter
//! markers plus a time-budgeted highlight reel.

use crate::common::{invalid, logistic, round, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Ev {
    pub t: f64,
    /// "kill" or "objective" (others are kept but only used as chapter anchors).
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim: Option<String>,
    /// Team credited with an objective.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub value: f64,
}

fn one() -> f64 {
    1.0
}
fn is_one(x: &f64) -> bool {
    *x == 1.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Stream {
    /// Exactly two teams: name -> roster.
    pub teams: BTreeMap<String, Vec<String>>,
    pub duration_s: f64,
    #[serde(default)]
    pub winner: Option<String>,
    pub events: Vec<Ev>,
}

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub kill_weight: f64,
    pub objective_weight: f64,
    pub scale: f64,
    pub respawn_s: f64,
    pub multikill_window: f64,
    pub wipe_window: f64,
    pub fight_gap: f64,
    pub swing_window: f64,
    pub swing_threshold: f64,
    pub comeback_threshold: f64,
    pub pre_roll: f64,
    pub post_roll: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            kill_weight: 1.0,
            objective_weight: 2.5,
            scale: 0.18,
            respawn_s: 25.0,
            multikill_window: 10.0,
            wipe_window: 20.0,
            fight_gap: 15.0,
            swing_window: 30.0,
            swing_threshold: 0.15,
            comeback_threshold: 0.3,
            pre_roll: 6.0,
            post_roll: 4.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Highlight {
    pub t_start: f64,
    pub t_end: f64,
    pub kind: String,
    pub label: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Fight {
    pub t_start: f64,
    pub t_end: f64,
    pub kills: BTreeMap<String, usize>,
    pub won_by: Option<String>,
    pub wp_delta: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Chapter {
    pub t: f64,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Index {
    pub wp_curve: Vec<(f64, f64)>,
    pub fights: Vec<Fight>,
    pub highlights: Vec<Highlight>,
    pub chapters: Vec<Chapter>,
    pub reel: Vec<Highlight>,
    pub reel_seconds: f64,
    pub issues: Vec<String>,
}

fn label_multi(n: usize) -> &'static str {
    match n {
        2 => "double kill",
        3 => "triple kill",
        4 => "quadra kill",
        5 => "penta kill",
        _ => "rampage",
    }
}

pub fn index(s: &Stream, p: Params, reel_budget: f64) -> Result<Index> {
    if s.teams.len() != 2 {
        return Err(invalid("stream needs exactly two teams"));
    }
    let names: Vec<&String> = s.teams.keys().collect();
    let (ta, tb) = (names[0].clone(), names[1].clone());
    let mut team_of: BTreeMap<&str, usize> = BTreeMap::new();
    for (k, (_, roster)) in s.teams.iter().enumerate() {
        for pl in roster {
            if team_of.insert(pl.as_str(), k).is_some() {
                return Err(invalid(format!("{pl} is on both rosters")));
            }
        }
    }
    let roster_len = [s.teams[&ta].len(), s.teams[&tb].len()];
    let mut issues = Vec::new();
    let mut dead_until: BTreeMap<&str, f64> = BTreeMap::new();
    let (mut kd, mut od) = (0.0f64, 0.0f64);
    let wp = |kd: f64, od: f64, t: f64| {
        let time = ((t + 60.0) / s.duration_s.max(1.0)).sqrt().min(1.5);
        logistic(p.scale * (p.kill_weight * kd + p.objective_weight * od) * (1.0 + 2.0 * time))
    };
    let mut curve = vec![(0.0, 0.5)];
    let mut highlights = Vec::new();
    let mut streak: BTreeMap<&str, (f64, f64, usize)> = BTreeMap::new();
    let mut deaths: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    let mut solo_kills: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
    let mut last_t = f64::NEG_INFINITY;
    let mut kills: Vec<(f64, usize)> = Vec::new();
    let flush_streak = |hl: &mut Vec<Highlight>, actor: &str, st: (f64, f64, usize)| {
        if st.2 >= 2 {
            hl.push(Highlight {
                t_start: st.0,
                t_end: st.1,
                kind: "multikill".into(),
                label: format!("{actor} {}", label_multi(st.2)),
                score: (st.2 * st.2) as f64,
            });
        }
    };
    for (i, e) in s.events.iter().enumerate() {
        if e.t < last_t {
            issues.push(format!("event {} at t={} is out of order", i + 1, e.t));
        }
        last_t = e.t;
        if e.t > s.duration_s {
            issues.push(format!("event {} after the end of the match", i + 1));
        }
        match e.kind.as_str() {
            "kill" => {
                let (Some(a), Some(v)) = (e.actor.as_deref(), e.victim.as_deref()) else {
                    issues.push(format!("kill {} without actor/victim", i + 1));
                    continue;
                };
                let (Some(&at), Some(&vt)) = (team_of.get(a), team_of.get(v)) else {
                    issues.push(format!("kill {}: unknown player in {a} -> {v}", i + 1));
                    continue;
                };
                if at == vt {
                    issues.push(format!("kill {}: {a} kills teammate {v}", i + 1));
                    continue;
                }
                if dead_until.get(a).is_some_and(|&d| d > e.t) {
                    issues.push(format!("kill {}: {a} acts while dead at t={}", i + 1, e.t));
                }
                if dead_until.get(v).is_some_and(|&d| d > e.t) {
                    issues.push(format!("kill {}: {v} dies twice at t={}", i + 1, e.t));
                }
                // Clutch: actor is the last one alive on their team.
                let alive_mates = s.teams[names[at]]
                    .iter()
                    .filter(|m| dead_until.get(m.as_str()).is_none_or(|&d| d <= e.t))
                    .count();
                let entry = solo_kills.entry(a).or_insert((e.t, 0));
                if alive_mates == 1 {
                    if entry.1 == 0 {
                        entry.0 = e.t;
                    }
                    entry.1 += 1;
                    if entry.1 == 2 {
                        highlights.push(Highlight {
                            t_start: entry.0,
                            t_end: e.t,
                            kind: "clutch".into(),
                            label: format!("{a} clutches as last alive"),
                            score: 12.0,
                        });
                    }
                } else {
                    *entry = (e.t, 0);
                }
                dead_until.insert(v, e.t + p.respawn_s);
                kd += if at == 0 { 1.0 } else { -1.0 };
                kills.push((e.t, at));
                let st = streak.entry(a).or_insert((e.t, e.t, 0));
                if st.2 > 0 && e.t - st.1 <= p.multikill_window {
                    st.1 = e.t;
                    st.2 += 1;
                } else {
                    let old = *st;
                    *st = (e.t, e.t, 1);
                    flush_streak(&mut highlights, a, old);
                }
                // Team wipe: every member of the victim's team died within the window.
                let d = &mut deaths[vt];
                d.push(e.t);
                let recent = d.iter().filter(|&&x| e.t - x <= p.wipe_window).count();
                if recent == roster_len[vt] {
                    highlights.push(Highlight {
                        t_start: e.t - p.wipe_window.min(e.t),
                        t_end: e.t,
                        kind: "wipe".into(),
                        label: format!("{} wiped by {}", names[vt], names[at]),
                        score: 10.0,
                    });
                }
            }
            "objective" => {
                match e
                    .team
                    .as_deref()
                    .and_then(|t| s.teams.keys().position(|k| k == t))
                {
                    Some(0) => od += e.value,
                    Some(_) => od -= e.value,
                    None => issues.push(format!("objective {} without a known team", i + 1)),
                }
            }
            _ => {}
        }
        curve.push((e.t, wp(kd, od, e.t)));
    }
    for (a, st) in streak.clone() {
        flush_streak(&mut highlights, a, st);
    }
    // Swings: largest |dWP| over the window ending at each event; non-overlapping maxima.
    let mut swings: Vec<(f64, f64, f64)> = Vec::new();
    for j in 0..curve.len() {
        let (tj, wj) = curve[j];
        let mut best = (0.0, tj);
        for &(ti, wi) in curve[..j].iter().rev() {
            if tj - ti > p.swing_window {
                break;
            }
            if (wj - wi).abs() > best.0 {
                best = ((wj - wi).abs(), ti);
            }
        }
        if best.0 >= p.swing_threshold {
            swings.push((best.1, tj, best.0));
        }
    }
    swings.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.total_cmp(&b.0)));
    let mut taken: Vec<(f64, f64)> = Vec::new();
    for (t0, t1, mag) in swings {
        if taken.iter().any(|&(a, b)| t0 <= b && a <= t1) {
            continue;
        }
        taken.push((t0, t1));
        highlights.push(Highlight {
            t_start: t0,
            t_end: t1,
            kind: "swing".into(),
            label: format!("win probability swing {:.0}%", mag * 100.0),
            score: round(30.0 * mag, 3),
        });
    }
    // Comeback: the eventual winner was far behind.
    if let Some(w) = &s.winner {
        let wi = s
            .teams
            .keys()
            .position(|k| k == w)
            .ok_or_else(|| invalid("winner is not a team"))?;
        let pw = |x: f64| if wi == 0 { x } else { 1.0 - x };
        if let Some((k, &(tl, low))) = curve
            .iter()
            .enumerate()
            .min_by(|a, b| pw(a.1 .1).total_cmp(&pw(b.1 .1)))
        {
            if pw(low) < p.comeback_threshold {
                let back = curve[k..]
                    .iter()
                    .find(|c| pw(c.1) >= 0.5)
                    .map(|c| c.0)
                    .unwrap_or(s.duration_s);
                highlights.push(Highlight {
                    t_start: tl,
                    t_end: back,
                    kind: "comeback".into(),
                    label: format!(
                        "{w} comes back from {:.0}% win probability",
                        pw(low) * 100.0
                    ),
                    score: round(25.0 * (0.5 - pw(low)), 3),
                });
            }
        }
    }
    highlights.sort_by(|a, b| {
        a.t_start
            .total_cmp(&b.t_start)
            .then(b.score.total_cmp(&a.score))
    });
    // Fights: kill clusters.
    let wp_at = |t: f64| {
        curve
            .iter()
            .rev()
            .find(|c| c.0 <= t)
            .map(|c| c.1)
            .unwrap_or(0.5)
    };
    let mut fights: Vec<Fight> = Vec::new();
    let mut k = 0;
    while k < kills.len() {
        let mut j = k;
        while j + 1 < kills.len() && kills[j + 1].0 - kills[j].0 <= p.fight_gap {
            j += 1;
        }
        if j > k {
            let mut c = [0usize; 2];
            for x in &kills[k..=j] {
                c[x.1] += 1;
            }
            let won_by = match c[0].cmp(&c[1]) {
                std::cmp::Ordering::Greater => Some(ta.clone()),
                std::cmp::Ordering::Less => Some(tb.clone()),
                _ => None,
            };
            let before = curve
                .iter()
                .rev()
                .find(|cv| cv.0 < kills[k].0)
                .map(|cv| cv.1)
                .unwrap_or(0.5);
            fights.push(Fight {
                t_start: kills[k].0,
                t_end: kills[j].0,
                kills: [(ta.clone(), c[0]), (tb.clone(), c[1])]
                    .into_iter()
                    .collect(),
                won_by,
                wp_delta: round(wp_at(kills[j].0) - before, 4),
            });
        }
        k = j + 1;
    }
    // Chapters.
    let mut chapters = vec![Chapter {
        t: 0.0,
        title: "Opening".into(),
    }];
    for (n, f) in fights.iter().enumerate() {
        chapters.push(Chapter {
            t: (f.t_start - p.pre_roll).max(0.0),
            title: format!(
                "Fight {} ({}-{}{})",
                n + 1,
                f.kills[&ta],
                f.kills[&tb],
                f.won_by
                    .as_ref()
                    .map(|w| format!(", {w}"))
                    .unwrap_or_default()
            ),
        });
    }
    for e in s.events.iter().filter(|e| e.kind == "objective") {
        chapters.push(Chapter {
            t: e.t,
            title: format!(
                "{} takes {}",
                e.team.as_deref().unwrap_or("?"),
                e.name.as_deref().unwrap_or("objective")
            ),
        });
    }
    chapters.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.title.cmp(&b.title)));
    chapters.dedup_by(|b, a| {
        b.t - a.t < 1.0 && b.title.starts_with("Fight") == a.title.starts_with("Fight")
    });
    // Reel: best highlights within the time budget, padded and merged.
    let mut ranked: Vec<&Highlight> = highlights.iter().collect();
    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(a.t_start.total_cmp(&b.t_start))
    });
    let mut clips: Vec<Highlight> = Vec::new();
    let span = |c: &[Highlight]| c.iter().map(|h| h.t_end - h.t_start).sum::<f64>();
    for h in ranked {
        let mut clip = h.clone();
        clip.t_start = (clip.t_start - p.pre_roll).max(0.0);
        clip.t_end = (clip.t_end + p.post_roll).min(s.duration_s);
        let mut trial = clips.clone();
        trial.push(clip);
        trial.sort_by(|a, b| a.t_start.total_cmp(&b.t_start));
        let mut merged: Vec<Highlight> = Vec::new();
        for c in trial {
            match merged.last_mut() {
                Some(m) if c.t_start <= m.t_end => {
                    m.t_end = m.t_end.max(c.t_end);
                    m.score += c.score;
                    if !m.label.contains(&c.label) {
                        m.label = format!("{} + {}", m.label, c.label);
                    }
                    if m.kind != c.kind {
                        m.kind = "mixed".into();
                    }
                }
                _ => merged.push(c),
            }
        }
        if span(&merged) <= reel_budget {
            clips = merged;
        }
    }
    Ok(Index {
        wp_curve: curve
            .iter()
            .map(|&(t, w)| (round(t, 2), round(w, 4)))
            .collect(),
        reel_seconds: round(span(&clips), 2),
        fights,
        highlights,
        chapters,
        reel: clips,
        issues,
    })
}

/// Synthetic stream: two teams of five, fights every 40–120 s, objectives after won fights.
pub fn generate(duration: f64, seed: u64) -> Stream {
    let mut rng = Rng::new(seed);
    let rosters = [
        ("Garnet", ["Aster", "Brin", "Corvo", "Dela", "Eskel"]),
        ("Indigo", ["Fenn", "Gisla", "Harrow", "Ione", "Jory"]),
    ];
    let mut teams = BTreeMap::new();
    for (t, r) in &rosters {
        teams.insert(
            t.to_string(),
            r.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
        );
    }
    // Team strength drifts so comebacks happen.
    let mut edge = 0.5 + 0.3 * (rng.next_f64() - 0.5);
    let mut events = Vec::new();
    let mut t = 30.0 + 30.0 * rng.next_f64();
    let mut dead_until = BTreeMap::new();
    let mut score = 0.0;
    while t < duration - 20.0 {
        let n = 1 + rng.below(7);
        let mut ft = t;
        let mut garnet_kills = 0i32;
        for _ in 0..n {
            ft += 1.0 + 5.0 * rng.next_f64();
            if ft >= duration {
                break;
            }
            let side = usize::from(rng.next_f64() >= edge);
            let alive = |team: usize, d: &BTreeMap<String, f64>| -> Vec<String> {
                rosters[team]
                    .1
                    .iter()
                    .filter(|p| d.get(**p).is_none_or(|&x| x <= ft))
                    .map(|p| p.to_string())
                    .collect()
            };
            let (atk, vic) = (alive(side, &dead_until), alive(1 - side, &dead_until));
            if atk.is_empty() || vic.is_empty() {
                continue;
            }
            // Hot hands: the first alive attacker gets more kills.
            let a = if rng.next_f64() < 0.5 {
                atk[0].clone()
            } else {
                atk[rng.below(atk.len())].clone()
            };
            let v = vic[rng.below(vic.len())].clone();
            dead_until.insert(v.clone(), ft + 25.0);
            garnet_kills += if side == 0 { 1 } else { -1 };
            events.push(Ev {
                t: round(ft, 2),
                kind: "kill".into(),
                actor: Some(a),
                victim: Some(v),
                team: None,
                name: None,
                value: 1.0,
            });
        }
        if garnet_kills.abs() >= 2 && ft + 10.0 < duration {
            let team = if garnet_kills > 0 { "Garnet" } else { "Indigo" };
            score += if garnet_kills > 0 { 1.0 } else { -1.0 };
            events.push(Ev {
                t: round(ft + 8.0, 2),
                kind: "objective".into(),
                actor: None,
                victim: None,
                team: Some(team.into()),
                name: Some(
                    if rng.next_f64() < 0.6 {
                        "tower"
                    } else {
                        "relic"
                    }
                    .into(),
                ),
                value: 1.0,
            });
        }
        edge = (edge + 0.15 * (rng.next_f64() - 0.5)).clamp(0.2, 0.8);
        t = ft + 40.0 + 80.0 * rng.next_f64();
    }
    Stream {
        teams,
        duration_s: duration,
        winner: Some(
            if score + (edge - 0.5) * 4.0 >= 0.0 {
                "Garnet"
            } else {
                "Indigo"
            }
            .into(),
        ),
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(events: Vec<Ev>) -> Stream {
        let mut teams = BTreeMap::new();
        teams.insert("A".to_string(), vec!["a1".into(), "a2".into()]);
        teams.insert("B".to_string(), vec!["b1".into(), "b2".into()]);
        Stream {
            teams,
            duration_s: 600.0,
            winner: Some("B".into()),
            events,
        }
    }

    fn kill(t: f64, a: &str, v: &str) -> Ev {
        Ev {
            t,
            kind: "kill".into(),
            actor: Some(a.into()),
            victim: Some(v.into()),
            team: None,
            name: None,
            value: 1.0,
        }
    }

    #[test]
    fn multikill_wipe_clutch_and_comeback() {
        let s = stream(vec![
            kill(10.0, "a1", "b1"),
            kill(14.0, "a1", "b2"), // double kill + wipe of B
            kill(100.0, "b1", "a2"),
            kill(105.0, "a1", "b2"), // a1 alone: clutch starts
            kill(108.0, "a1", "b1"), // clutch
            kill(300.0, "b1", "a1"),
            kill(301.0, "b2", "a2"),
            kill(400.0, "b1", "a1"),
            kill(401.0, "b2", "a2"),
            kill(500.0, "b1", "a1"),
            kill(501.0, "b2", "a2"),
        ]);
        let ix = index(&s, Params::default(), 120.0).unwrap();
        assert!(ix.issues.is_empty(), "{:?}", ix.issues);
        let kinds: Vec<&str> = ix.highlights.iter().map(|h| h.kind.as_str()).collect();
        for k in ["multikill", "wipe", "clutch", "comeback"] {
            assert!(kinds.contains(&k), "missing {k} in {kinds:?}");
        }
        assert!(ix.reel_seconds <= 120.0);
        assert!(ix.fights.len() >= 4);
    }

    #[test]
    fn invalid_events_are_reported() {
        let s = stream(vec![
            kill(20.0, "a1", "a2"),
            kill(10.0, "a1", "zz"),
            kill(30.0, "b1", "a1"),
            kill(31.0, "a1", "b2"),
        ]);
        let ix = index(&s, Params::default(), 60.0).unwrap();
        assert_eq!(ix.issues.len(), 4, "{:?}", ix.issues);
    }

    #[test]
    fn generated_stream_is_clean_and_deterministic() {
        let a = generate(1500.0, 4);
        let b = generate(1500.0, 4);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        let ix = index(&a, Params::default(), 90.0).unwrap();
        assert!(ix.issues.is_empty(), "{:?}", ix.issues);
        assert!(!ix.highlights.is_empty());
    }
}
