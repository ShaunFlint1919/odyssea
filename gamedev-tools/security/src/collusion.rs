//! Collusion detection: win trading (pairs that meet far more often than
//! matchmaking predicts, with lopsided or strictly alternating outcomes,
//! tested with exact Poisson / binomial tails) and soft-teaming (opponents
//! who spend long periods near each other while dealing far less damage
//! than the population damage-per-proximity rate predicts).

use crate::common::{round_to, FxMap, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchPlayer {
    pub id: String,
    pub team: u32,
    /// 1 = winner.
    pub placement: u32,
    #[serde(default)]
    pub damage_to: BTreeMap<String, f64>,
    /// Seconds spent within engagement range of each other player.
    #[serde(default)]
    pub proximity_s: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Match {
    pub id: String,
    pub t: u64,
    pub players: Vec<MatchPlayer>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchLog {
    pub matches: Vec<Match>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollusionParams {
    pub alpha: f64,
    pub min_meetings: usize,
    pub alternation: f64,
    pub min_proximity_s: f64,
    pub min_shared_matches: usize,
    pub damage_ratio: f64,
}

impl Default for CollusionParams {
    fn default() -> Self {
        CollusionParams {
            alpha: 1e-4,
            min_meetings: 6,
            alternation: 0.9,
            min_proximity_s: 300.0,
            min_shared_matches: 4,
            damage_ratio: 0.1,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Flag {
    WinTrading {
        a: String,
        b: String,
        meetings: usize,
        expected: f64,
        a_wins: usize,
        p_pairing: f64,
        p_outcome: f64,
        alternation: f64,
    },
    SoftTeaming {
        a: String,
        b: String,
        shared_matches: usize,
        proximity_s: f64,
        damage: f64,
        expected_damage: f64,
    },
}

fn ln_fact(n: usize) -> f64 {
    (2..=n).map(|i| (i as f64).ln()).sum()
}

/// P(X >= k) for X ~ Poisson(lambda).
pub fn poisson_upper(k: usize, lambda: f64) -> f64 {
    if k == 0 {
        return 1.0;
    }
    let mut term = (-lambda).exp();
    let mut cdf = term;
    for i in 1..k {
        term *= lambda / i as f64;
        cdf += term;
    }
    (1.0 - cdf).max(0.0)
}

/// Exact two-sided binomial test with p = 0.5.
pub fn binom_two_sided(k: usize, n: usize) -> f64 {
    let lp =
        |i: usize| ln_fact(n) - ln_fact(i) - ln_fact(n - i) - n as f64 * std::f64::consts::LN_2;
    let pk = lp(k);
    (0..=n)
        .map(lp)
        .filter(|&l| l <= pk + 1e-9)
        .map(f64::exp)
        .sum::<f64>()
        .min(1.0)
}

/// Unordered pair as (smaller id, larger id). Interned ids are assigned in
/// sorted string order, so this matches ordering the id strings.
fn pair(a: u32, b: u32) -> (u32, u32) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Intern every player id appearing in `ms` as a u32 whose order matches the
/// string order (so `BTreeMap<(u32, u32), _>` iterates like the string keys).
fn intern<'a>(ms: &[&'a Match]) -> (Vec<&'a str>, FxMap<&'a str, u32>) {
    let mut names: Vec<&str> = ms
        .iter()
        .flat_map(|m| m.players.iter().map(|p| p.id.as_str()))
        .collect();
    names.sort_unstable();
    names.dedup();
    let index = names
        .iter()
        .enumerate()
        .map(|(i, n)| (*n, i as u32))
        .collect();
    (names, index)
}

pub fn detect(log: &MatchLog, p: &CollusionParams) -> Vec<Flag> {
    let mut flags = Vec::new();
    let mut ms: Vec<&Match> = log.matches.iter().collect();
    ms.sort_by(|a, b| a.t.cmp(&b.t).then_with(|| a.id.cmp(&b.id)));
    let (names, index) = intern(&ms);
    let id = |s: &str| index[s];

    // ---- win trading over 1v1 matches
    let duels: Vec<&Match> = ms
        .iter()
        .copied()
        .filter(|m| m.players.len() == 2)
        .collect();
    let mut appearances: Vec<usize> = vec![0; names.len()];
    let mut seq: FxMap<(u32, u32), Vec<bool>> = FxMap::default();
    for m in &duels {
        let (x, y) = (&m.players[0], &m.players[1]);
        let (xi, yi) = (id(&x.id), id(&y.id));
        appearances[xi as usize] += 1;
        appearances[yi as usize] += 1;
        let key = pair(xi, yi);
        let winner = if x.placement <= y.placement { xi } else { yi };
        seq.entry(key).or_default().push(winner == key.0);
    }
    let total: usize = appearances.iter().sum();
    let mut seq: Vec<((u32, u32), Vec<bool>)> = seq.into_iter().collect();
    seq.sort_unstable_by_key(|e| e.0);
    for &((a, b), ref s) in &seq {
        let n = s.len();
        if n < p.min_meetings {
            continue;
        }
        let (na, nb) = (
            appearances[a as usize] as f64,
            appearances[b as usize] as f64,
        );
        // Each of a's games picks an opponent ~ proportional to their activity.
        let expected = na * nb / (total as f64 - na).max(1.0);
        let p_pairing = poisson_upper(n, expected);
        let a_wins = s.iter().filter(|&&w| w).count();
        let p_outcome = binom_two_sided(a_wins, n);
        let alternation = s.windows(2).filter(|w| w[0] != w[1]).count() as f64 / (n - 1) as f64;
        if p_pairing < p.alpha && (p_outcome < p.alpha.sqrt() || alternation >= p.alternation) {
            flags.push(Flag::WinTrading {
                a: names[a as usize].to_string(),
                b: names[b as usize].to_string(),
                meetings: n,
                expected: round_to(expected, 3),
                a_wins,
                p_pairing,
                p_outcome: round_to(p_outcome, 6),
                alternation: round_to(alternation, 3),
            });
        }
    }

    // ---- soft-teaming over team-vs-team / FFA matches
    #[derive(Default)]
    struct Acc {
        prox: f64,
        dmg: f64,
        shared: usize,
        /// 1 + index of the last match that counted towards `shared`.
        last_match: usize,
    }
    let mut acc: FxMap<(u32, u32), Acc> = FxMap::default();
    // Per-id team for the current match, valid when stamp == match index + 1.
    let mut team_of: Vec<u32> = vec![0; names.len()];
    let mut stamp: Vec<usize> = vec![0; names.len()];
    for (mi, m) in ms.iter().filter(|m| m.players.len() > 2).enumerate() {
        let mark = mi + 1;
        // On duplicate ids the last entry wins, as in a map.
        for pl in &m.players {
            let i = id(&pl.id) as usize;
            team_of[i] = pl.team;
            stamp[i] = mark;
        }
        for pl in &m.players {
            let me = id(&pl.id);
            for (other, &prox) in &pl.proximity_s {
                let Some(oi) = index.get(other.as_str()).copied() else {
                    continue;
                };
                if stamp[oi as usize] != mark || team_of[oi as usize] == pl.team {
                    continue;
                }
                let key = pair(me, oi);
                let e = acc.entry(key).or_default();
                // Proximity is symmetric; count it once (take the reporter with the smaller id).
                if me < oi {
                    e.prox += prox;
                }
                e.dmg += pl.damage_to.get(other).copied().unwrap_or(0.0);
                if e.last_match != mark {
                    e.last_match = mark;
                    e.shared += 1;
                }
            }
        }
    }
    let mut acc: Vec<((u32, u32), Acc)> = acc.into_iter().collect();
    acc.sort_unstable_by_key(|e| e.0);
    let (sp, sd) = acc
        .iter()
        .map(|e| &e.1)
        .fold((0.0, 0.0), |(p0, d0), a| (p0 + a.prox, d0 + a.dmg));
    let rate = if sp > 0.0 { sd / sp } else { 0.0 };
    for &((a, b), ref x) in &acc {
        let expected = rate * x.prox;
        if x.prox >= p.min_proximity_s
            && x.shared >= p.min_shared_matches
            && x.dmg <= p.damage_ratio * expected
        {
            flags.push(Flag::SoftTeaming {
                a: names[a as usize].to_string(),
                b: names[b as usize].to_string(),
                shared_matches: x.shared,
                proximity_s: round_to(x.prox, 1),
                damage: round_to(x.dmg, 1),
                expected_damage: round_to(expected, 1),
            });
        }
    }
    flags
}

// ---------------------------------------------------------------- generator

pub fn generate(seed: u64, players: usize, duels: usize, ffa: usize, cheats: bool) -> MatchLog {
    let mut rng = Rng::new(seed);
    let ids: Vec<String> = (0..players).map(|i| format!("p{:03}", i + 1)).collect();
    let skill: Vec<f64> = (0..players).map(|_| rng.normal() * 200.0).collect();
    let mut log = MatchLog::default();
    let mut t = 0u64;
    let duel = |rng: &mut Rng, a: usize, b: usize, a_wins: Option<bool>, t: u64, n: usize| {
        let pa = 1.0 / (1.0 + 10f64.powf((skill[b] - skill[a]) / 400.0));
        let aw = a_wins.unwrap_or_else(|| rng.chance(pa));
        let mk = |i: usize, win: bool| MatchPlayer {
            id: ids[i].clone(),
            team: i as u32,
            placement: if win { 1 } else { 2 },
            damage_to: BTreeMap::new(),
            proximity_s: BTreeMap::new(),
        };
        Match {
            id: format!("d{n:05}"),
            t,
            players: vec![mk(a, aw), mk(b, !aw)],
        }
    };
    for n in 0..duels {
        t += 60;
        let a = rng.below(players as u64) as usize;
        let mut b = rng.below(players as u64 - 1) as usize;
        if b >= a {
            b += 1;
        }
        log.matches.push(duel(&mut rng, a, b, None, t, n));
        if cheats && n % 25 == 0 {
            // p001/p002 snipe each other's queue and alternate wins.
            t += 60;
            log.matches
                .push(duel(&mut rng, 0, 1, Some((n / 25) % 2 == 0), t, duels + n));
        }
    }
    for n in 0..ffa {
        t += 600;
        let mut lobby: Vec<usize> = Vec::new();
        if cheats && n % 3 == 0 {
            lobby.extend([2, 3]);
        }
        while lobby.len() < 8 {
            let c = rng.below(players as u64) as usize;
            if !lobby.contains(&c) {
                lobby.push(c);
            }
        }
        let mut ps: Vec<MatchPlayer> = lobby
            .iter()
            .map(|&i| MatchPlayer {
                id: ids[i].clone(),
                team: i as u32,
                placement: 0,
                damage_to: BTreeMap::new(),
                proximity_s: BTreeMap::new(),
            })
            .collect();
        for x in 0..ps.len() {
            for y in (x + 1)..ps.len() {
                let colluding =
                    cheats && lobby[x].min(lobby[y]) == 2 && lobby[x].max(lobby[y]) == 3;
                let prox = if colluding {
                    rng.range(120.0, 240.0)
                } else {
                    -(1.0 - rng.f64()).ln() * 30.0
                };
                let (dxy, dyx) = if colluding {
                    (0.0, 0.0)
                } else {
                    (prox * rng.range(0.5, 3.0), prox * rng.range(0.5, 3.0))
                };
                let (ix, iy) = (ps[x].id.clone(), ps[y].id.clone());
                ps[x].proximity_s.insert(iy.clone(), round_to(prox, 1));
                ps[y].proximity_s.insert(ix.clone(), round_to(prox, 1));
                ps[x].damage_to.insert(iy, round_to(dxy, 1));
                ps[y].damage_to.insert(ix, round_to(dyx, 1));
            }
        }
        let mut order: Vec<usize> = (0..ps.len()).collect();
        order.sort_by_key(|_| rng.next_u64());
        for (place, i) in order.into_iter().enumerate() {
            ps[i].placement = place as u32 + 1;
        }
        log.matches.push(Match {
            id: format!("f{n:05}"),
            t,
            players: ps,
        });
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_helpers() {
        assert!((binom_two_sided(5, 10) - 1.0).abs() < 1e-9);
        assert!((binom_two_sided(0, 10) - 2.0 / 1024.0).abs() < 1e-12);
        assert!((poisson_upper(1, 2.0) - (1.0 - (-2.0f64).exp())).abs() < 1e-12);
        assert!(poisson_upper(20, 0.5) < 1e-15);
    }

    #[test]
    fn clean_log_has_no_flags() {
        let log = generate(2, 80, 2000, 200, false);
        let f = detect(&log, &CollusionParams::default());
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn injected_collusion_found() {
        let log = generate(2, 80, 2000, 200, true);
        let f = detect(&log, &CollusionParams::default());
        assert!(
            f.iter()
                .any(|x| matches!(x, Flag::WinTrading { a, b, .. } if a == "p001" && b == "p002")),
            "{f:?}"
        );
        assert!(
            f.iter()
                .any(|x| matches!(x, Flag::SoftTeaming { a, b, .. } if a == "p003" && b == "p004")),
            "{f:?}"
        );
        assert_eq!(f.len(), 2, "{f:?}");
    }
}
