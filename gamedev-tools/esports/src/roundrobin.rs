//! Round-robin scheduling: the canonical circle-method 1-factorisation (which
//! has the minimum n−2 home/away breaks), optional mirrored second leg, round
//! re-ordering by local search to dodge team unavailability, time-slot and
//! venue assignment, and a constraint checker for any schedule.

use crate::common::{format_datetime, invalid, parse_datetime, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
pub struct TeamCfg {
    pub name: String,
    /// Home venue; teams may share one. Defaults to "<name> Arena".
    #[serde(default)]
    pub venue: Option<String>,
    /// Dates (YYYY-MM-DD) the team cannot play.
    #[serde(default)]
    pub unavailable: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// First matchday, YYYY-MM-DD.
    pub start_date: String,
    #[serde(default = "three")]
    pub days_between_rounds: i64,
    /// Kick-off times within a matchday, HH:MM.
    #[serde(default = "default_slots")]
    pub slots: Vec<String>,
    /// Matches that may run in the same slot (e.g. number of broadcast streams).
    #[serde(default = "two")]
    pub parallel: usize,
    #[serde(default)]
    pub double: bool,
    #[serde(default = "two_i")]
    pub min_rest_days: i64,
    /// Longest allowed run of consecutive home (or away) games.
    #[serde(default = "two")]
    pub max_consecutive: usize,
    pub teams: Vec<TeamCfg>,
}

fn three() -> i64 {
    3
}
fn two() -> usize {
    2
}
fn two_i() -> i64 {
    2
}
fn default_slots() -> Vec<String> {
    vec!["17:00".into(), "19:30".into()]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Fixture {
    pub round: usize,
    pub start: String,
    pub home: String,
    pub away: String,
    pub venue: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Schedule {
    pub matches: Vec<Fixture>,
}

/// Canonical circle-method rounds for `n` (even) team indices: (home, away) pairs.
pub fn circle(n: usize) -> Vec<Vec<(usize, usize)>> {
    assert!(n >= 2 && n.is_multiple_of(2));
    let m = n - 1;
    (0..m)
        .map(|r| {
            let mut round = Vec::with_capacity(n / 2);
            round.push(if r % 2 == 1 { (m, r) } else { (r, m) });
            for k in 1..n / 2 {
                let a = (r + k) % m;
                let b = (r + m - k) % m;
                round.push(if k % 2 == 1 { (a, b) } else { (b, a) });
            }
            round
        })
        .collect()
}

/// Number of home (or away) runs longer than `max` across all teams.
pub fn long_runs(rounds: &[Vec<(usize, usize)>], n: usize, max: usize) -> usize {
    let mut last: Vec<Option<bool>> = vec![None; n];
    let mut run = vec![0usize; n];
    let mut over = 0;
    for r in rounds {
        for &(h, a) in r {
            if h >= n || a >= n {
                // A rest (bye against the phantom team) resets the pattern.
                let t = h.min(a);
                if t < n {
                    last[t] = None;
                    run[t] = 0;
                }
                continue;
            }
            for (t, home) in [(h, true), (a, false)] {
                run[t] = if last[t] == Some(home) { run[t] + 1 } else { 1 };
                last[t] = Some(home);
                if run[t] == max + 1 {
                    over += 1;
                }
            }
        }
    }
    over
}

/// Number of breaks (two consecutive home or two consecutive away games) per team.
pub fn breaks(rounds: &[Vec<(usize, usize)>], n: usize) -> Vec<usize> {
    let mut last: Vec<Option<bool>> = vec![None; n];
    let mut b = vec![0; n];
    for r in rounds {
        for &(h, a) in r {
            if h >= n || a >= n {
                let t = h.min(a);
                if t < n {
                    last[t] = None;
                }
                continue;
            }
            for (t, home) in [(h, true), (a, false)] {
                if last[t] == Some(home) {
                    b[t] += 1;
                }
                last[t] = Some(home);
            }
        }
    }
    b
}

fn day_of(s: &str) -> Result<i64> {
    Ok(parse_datetime(&format!("{}T00:00", s.trim()))? / 1440)
}

fn slot_minutes(s: &str) -> Result<i64> {
    let m = parse_datetime(&format!("1970-01-01T{}", s.trim()))?;
    Ok(m)
}

#[derive(Debug, Clone, Serialize)]
pub struct Generated {
    pub schedule: Schedule,
    pub breaks: BTreeMap<String, usize>,
    pub total_breaks: usize,
    pub round_order: Vec<usize>,
    pub unavailability_conflicts: usize,
}

/// Generates a schedule. `seed` draws which team gets which circle position.
pub fn generate(cfg: &Config, seed: u64) -> Result<Generated> {
    let n = cfg.teams.len();
    if n < 2 {
        return Err(invalid("need at least 2 teams"));
    }
    let mut names = BTreeSet::new();
    for t in &cfg.teams {
        if !names.insert(&t.name) {
            return Err(invalid(format!("duplicate team {:?}", t.name)));
        }
    }
    let padded = n + n % 2;
    let mut perm: Vec<usize> = (0..padded).collect();
    Rng::new(seed).shuffle(&mut perm);
    let mut rounds: Vec<Vec<(usize, usize)>> = circle(padded)
        .into_iter()
        .map(|r| r.into_iter().map(|(h, a)| (perm[h], perm[a])).collect())
        .collect();
    if cfg.double {
        let second: Vec<Vec<(usize, usize)>> = rounds
            .iter()
            .map(|r| r.iter().map(|&(h, a)| (a, h)).collect())
            .collect();
        rounds.extend(second);
    }
    let start = day_of(&cfg.start_date)?;
    let unavail: Vec<BTreeSet<i64>> = cfg
        .teams
        .iter()
        .map(|t| {
            t.unavailable
                .iter()
                .map(|d| day_of(d))
                .collect::<Result<_>>()
        })
        .collect::<Result<_>>()?;
    let conflicts = |rounds: &[Vec<(usize, usize)>], order: &[usize]| -> usize {
        order
            .iter()
            .enumerate()
            .map(|(pos, &r)| {
                let day = start + pos as i64 * cfg.days_between_rounds;
                rounds[r]
                    .iter()
                    .filter(|&&(h, a)| {
                        h < n && a < n && (unavail[h].contains(&day) || unavail[a].contains(&day))
                    })
                    .count()
            })
            .sum()
    };
    let cost = |rounds: &[Vec<(usize, usize)>], order: &[usize]| -> usize {
        let ordered: Vec<Vec<(usize, usize)>> = order.iter().map(|&r| rounds[r].clone()).collect();
        conflicts(rounds, order) * 10_000
            + long_runs(&ordered, n, cfg.max_consecutive) * 100
            + breaks(&ordered, n).iter().sum::<usize>()
    };
    // Local search from the identity order and `RESTARTS` seeded shuffles.
    // Moves: swap two rounds; in a double round robin also flip which leg of a
    // pairing is at home (keeps legs balanced). First improvement; best optimum wins.
    const RESTARTS: usize = 24;
    let mut rng = Rng::new(seed ^ 0x5EED);
    let mut order: Vec<usize> = (0..rounds.len()).collect();
    let mut best_rounds = rounds.clone();
    let mut best = usize::MAX;
    for attempt in 0..=RESTARTS {
        let mut cur: Vec<usize> = (0..rounds.len()).collect();
        let mut rs = rounds.clone();
        if attempt > 0 {
            rng.shuffle(&mut cur);
        }
        let mut c_best = cost(&rs, &cur);
        let mut improved = true;
        while improved && c_best > 0 {
            improved = false;
            'swaps: for i in 0..cur.len() {
                for j in i + 1..cur.len() {
                    cur.swap(i, j);
                    let c = cost(&rs, &cur);
                    if c < c_best {
                        c_best = c;
                        improved = true;
                        break 'swaps;
                    }
                    cur.swap(i, j);
                }
            }
            if improved || !cfg.double {
                continue;
            }
            'flips: for x in 0..n {
                for y in x + 1..n {
                    let flip = |rs: &mut Vec<Vec<(usize, usize)>>| {
                        for r in rs.iter_mut() {
                            for m in r.iter_mut() {
                                if (m.0 == x && m.1 == y) || (m.0 == y && m.1 == x) {
                                    *m = (m.1, m.0);
                                }
                            }
                        }
                    };
                    flip(&mut rs);
                    let c = cost(&rs, &cur);
                    if c < c_best {
                        c_best = c;
                        improved = true;
                        break 'flips;
                    }
                    flip(&mut rs);
                }
            }
        }
        if c_best < best {
            best = c_best;
            order = cur;
            best_rounds = rs;
        }
        if best == 0 {
            break;
        }
    }
    let rounds = best_rounds;
    let slots: Vec<i64> = cfg
        .slots
        .iter()
        .map(|s| slot_minutes(s))
        .collect::<Result<_>>()?;
    if slots.is_empty() {
        return Err(invalid("need at least one slot"));
    }
    let venue = |t: usize| {
        cfg.teams[t]
            .venue
            .clone()
            .unwrap_or_else(|| format!("{} Arena", cfg.teams[t].name))
    };
    let mut matches = Vec::new();
    for (pos, &r) in order.iter().enumerate() {
        let day = start + pos as i64 * cfg.days_between_rounds;
        let mut used: BTreeSet<(usize, String)> = BTreeSet::new();
        let mut load = vec![0usize; slots.len()];
        // Games against the phantom team (odd n) are rests.
        for &(h, a) in rounds[r].iter().filter(|&&(h, a)| h < n && a < n) {
            let v = venue(h);
            // Earliest slot with capacity and a free venue; overflow goes to the least-loaded slot.
            let s = (0..slots.len())
                .find(|&s| load[s] < cfg.parallel && !used.contains(&(s, v.clone())))
                .unwrap_or_else(|| (0..slots.len()).min_by_key(|&s| load[s]).unwrap());
            load[s] += 1;
            used.insert((s, v.clone()));
            matches.push(Fixture {
                round: pos + 1,
                start: format_datetime(day * 1440 + slots[s]),
                home: cfg.teams[h].name.clone(),
                away: cfg.teams[a].name.clone(),
                venue: v,
            });
        }
    }
    let ordered: Vec<Vec<(usize, usize)>> = order.iter().map(|&r| rounds[r].clone()).collect();
    let b = breaks(&ordered, n);
    Ok(Generated {
        schedule: Schedule { matches },
        breaks: cfg
            .teams
            .iter()
            .zip(&b)
            .map(|(t, &x)| (t.name.clone(), x))
            .collect(),
        total_breaks: b.iter().sum(),
        round_order: order.iter().map(|r| r + 1).collect(),
        unavailability_conflicts: conflicts(&rounds, &order),
    })
}

/// Validates `s` against the constraints in `cfg`. Returns violations.
pub fn check(cfg: &Config, s: &Schedule) -> Result<Vec<String>> {
    let mut v = Vec::new();
    let idx: BTreeMap<&str, usize> = cfg
        .teams
        .iter()
        .enumerate()
        .map(|(i, t)| (t.name.as_str(), i))
        .collect();
    let n = cfg.teams.len();
    let legs = if cfg.double { 2 } else { 1 };
    let mut pair_count: BTreeMap<(usize, usize), (usize, usize)> = BTreeMap::new();
    let mut per_team: Vec<Vec<(i64, bool, usize)>> = vec![Vec::new(); n];
    let mut venue_use: BTreeMap<(String, i64), usize> = BTreeMap::new();
    let mut slot_use: BTreeMap<i64, usize> = BTreeMap::new();
    for (k, m) in s.matches.iter().enumerate() {
        let (Some(&h), Some(&a)) = (idx.get(m.home.as_str()), idx.get(m.away.as_str())) else {
            v.push(format!(
                "match {}: unknown team in {} vs {}",
                k + 1,
                m.home,
                m.away
            ));
            continue;
        };
        if h == a {
            v.push(format!("match {}: {} plays itself", k + 1, m.home));
            continue;
        }
        let t = parse_datetime(&m.start)?;
        let e = pair_count.entry((h.min(a), h.max(a))).or_default();
        if h < a {
            e.0 += 1
        } else {
            e.1 += 1
        }
        per_team[h].push((t, true, m.round));
        per_team[a].push((t, false, m.round));
        let vu = venue_use.entry((m.venue.clone(), t)).or_default();
        *vu += 1;
        if *vu == 2 {
            v.push(format!("venue {} double-booked at {}", m.venue, m.start));
        }
        let su = slot_use.entry(t).or_default();
        *su += 1;
        if *su == cfg.parallel + 1 {
            v.push(format!(
                "more than {} parallel matches at {}",
                cfg.parallel, m.start
            ));
        }
        for (team, name) in [(h, &m.home), (a, &m.away)] {
            for d in &cfg.teams[team].unavailable {
                if day_of(d)? == t.div_euclid(1440) {
                    v.push(format!(
                        "{name} is unavailable on {d} ({} vs {})",
                        m.home, m.away
                    ));
                }
            }
        }
    }
    for i in 0..n {
        for j in i + 1..n {
            let (x, y) = pair_count.get(&(i, j)).copied().unwrap_or((0, 0));
            if x + y != legs {
                v.push(format!(
                    "{} vs {} meet {} times (want {legs})",
                    cfg.teams[i].name,
                    cfg.teams[j].name,
                    x + y
                ));
            } else if legs == 2 && x != 1 {
                v.push(format!(
                    "{} vs {}: home/away not balanced across legs",
                    cfg.teams[i].name, cfg.teams[j].name
                ));
            }
        }
    }
    for (i, games) in per_team.iter_mut().enumerate() {
        games.sort();
        let name = &cfg.teams[i].name;
        let mut run = 0;
        for w in 0..games.len() {
            if w > 0 {
                let (t0, h0, r0) = games[w - 1];
                let (t1, h1, r1) = games[w];
                if r0 == r1 {
                    v.push(format!("{name} plays twice in round {r1}"));
                }
                let rest = t1.div_euclid(1440) - t0.div_euclid(1440);
                if rest < cfg.min_rest_days && r0 != r1 {
                    v.push(format!(
                        "{name}: only {rest} rest day(s) before {}",
                        format_datetime(t1)
                    ));
                }
                // A skipped round (rest) resets the home/away run.
                run = if h0 == h1 && r1 == r0 + 1 { run + 1 } else { 1 };
            } else {
                run = 1;
            }
            if run == cfg.max_consecutive + 1 {
                v.push(format!(
                    "{name}: more than {} consecutive {} games",
                    cfg.max_consecutive,
                    if games[w].1 { "home" } else { "away" }
                ));
            }
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_is_a_valid_round_robin_with_min_breaks() {
        for n in [4usize, 6, 8, 10, 12] {
            let rounds = circle(n);
            let mut seen = BTreeSet::new();
            for r in &rounds {
                let mut in_round = BTreeSet::new();
                for &(h, a) in r {
                    assert!(in_round.insert(h) && in_round.insert(a));
                    assert!(seen.insert((h.min(a), h.max(a))));
                }
            }
            assert_eq!(seen.len(), n * (n - 1) / 2);
            assert_eq!(breaks(&rounds, n).iter().sum::<usize>(), n - 2, "n={n}");
        }
    }

    fn cfg(n: usize, double: bool) -> Config {
        Config {
            start_date: "2026-05-01".into(),
            days_between_rounds: 3,
            slots: default_slots(),
            parallel: 3,
            double,
            min_rest_days: 2,
            max_consecutive: 2,
            teams: (0..n)
                .map(|i| TeamCfg {
                    name: format!("T{i}"),
                    venue: None,
                    unavailable: vec![],
                })
                .collect(),
        }
    }

    #[test]
    fn generated_schedule_passes_checker_and_dodges_unavailability() {
        let mut c = cfg(7, true);
        c.teams[0].unavailable = vec!["2026-05-01".into(), "2026-05-04".into()];
        let g = generate(&c, 9).unwrap();
        assert_eq!(g.unavailability_conflicts, 0);
        assert_eq!(g.schedule.matches.len(), 7 * 6);
        let v = check(&c, &g.schedule).unwrap();
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn checker_flags_missing_and_rest() {
        let c = cfg(4, false);
        let g = generate(&c, 1).unwrap();
        let mut s = g.schedule.clone();
        s.matches.pop();
        s.matches[1].start = s.matches[0].start.clone();
        s.matches[1].venue = s.matches[0].venue.clone();
        let v = check(&c, &s).unwrap();
        assert!(v.iter().any(|x| x.contains("meet 0 times")));
        assert!(v.iter().any(|x| x.contains("double-booked")));
    }
}
