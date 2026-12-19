//! Ranked ladder design: hidden MMR (Elo with placement K) drives a visible
//! tier/division/points ladder with MMR-adjusted gains, promotion, demotion
//! protection and inactivity decay. Seasons are simulated (independent seeded
//! replicas) to get the population share per tier, checked against targets.

use crate::common::{elo_expect, invalid, round, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TierCfg {
    pub name: String,
    #[serde(default = "four")]
    pub divisions: usize,
    /// Target share of ranked players in this tier (percent).
    #[serde(default)]
    pub target_pct: Option<f64>,
}

fn four() -> usize {
    4
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LadderCfg {
    #[serde(default = "d_players")]
    pub players: usize,
    #[serde(default = "d_days")]
    pub days: usize,
    /// Each player's daily play probability is drawn uniformly in [min, max].
    #[serde(default = "d_act_min")]
    pub activity_min: f64,
    #[serde(default = "d_act_max")]
    pub activity_max: f64,
    #[serde(default = "d_skill_mean")]
    pub skill_mean: f64,
    #[serde(default = "d_skill_sd")]
    pub skill_sd: f64,
    #[serde(default = "d_start")]
    pub start_mmr: f64,
    #[serde(default = "d_k")]
    pub k: f64,
    #[serde(default = "d_pk")]
    pub placement_k: f64,
    #[serde(default = "d_pg")]
    pub placement_games: u32,
    /// MMR at the bottom of the lowest division.
    #[serde(default = "d_floor")]
    pub mmr_floor: f64,
    /// MMR width of one division (100 points).
    #[serde(default = "d_div_mmr")]
    pub division_mmr: f64,
    #[serde(default = "d_gain")]
    pub base_gain: f64,
    /// Points per MMR of (mmr - visible anchor) added to gains / removed from losses.
    #[serde(default = "d_adj")]
    pub gain_per_mmr: f64,
    #[serde(default = "d_min_gain")]
    pub min_gain: f64,
    #[serde(default = "d_max_gain")]
    pub max_gain: f64,
    /// Games after a promotion during which demotion is impossible.
    #[serde(default = "d_prot")]
    pub protection_games: u32,
    /// Tier index from which inactivity decay applies.
    #[serde(default)]
    pub decay_from_tier: Option<usize>,
    #[serde(default = "d_decay_days")]
    pub decay_after_days: u32,
    #[serde(default = "d_decay_pts")]
    pub decay_points: f64,
    /// Allowed |actual - target| in percentage points.
    #[serde(default = "d_tol")]
    pub tolerance_pct: f64,
    pub tiers: Vec<TierCfg>,
}

fn d_players() -> usize {
    4000
}
fn d_days() -> usize {
    60
}
fn d_act_min() -> f64 {
    0.1
}
fn d_act_max() -> f64 {
    0.9
}
fn d_skill_mean() -> f64 {
    1500.0
}
fn d_skill_sd() -> f64 {
    300.0
}
fn d_start() -> f64 {
    1200.0
}
fn d_k() -> f64 {
    24.0
}
fn d_pk() -> f64 {
    80.0
}
fn d_pg() -> u32 {
    10
}
fn d_floor() -> f64 {
    700.0
}
fn d_div_mmr() -> f64 {
    75.0
}
fn d_gain() -> f64 {
    20.0
}
fn d_adj() -> f64 {
    0.1
}
fn d_min_gain() -> f64 {
    8.0
}
fn d_max_gain() -> f64 {
    40.0
}
fn d_prot() -> u32 {
    3
}
fn d_decay_days() -> u32 {
    7
}
fn d_decay_pts() -> f64 {
    15.0
}
fn d_tol() -> f64 {
    5.0
}

#[derive(Debug, Clone)]
struct Player {
    skill: f64,
    activity: f64,
    mmr: f64,
    games: u32,
    /// Visible position in points: division index * 100 + points.
    pos: f64,
    protect: u32,
    idle: u32,
}

/// Result of one or more simulated seasons.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SeasonStats {
    /// Players per tier (summed over replicas); last entry is "unranked".
    pub tier_counts: Vec<u64>,
    pub division_counts: Vec<u64>,
    pub games: u64,
    /// Sum over replicas of the skill–visible rank Pearson correlation.
    pub corr_sum: f64,
    /// Ranked players whose visible rank lags their MMR by more than one division.
    pub lagging: u64,
    pub replicas: u64,
}

impl LadderCfg {
    pub fn validate(&self) -> Result<usize> {
        if self.tiers.is_empty() {
            return Err(invalid("ladder needs at least one tier"));
        }
        if self.players < 2 {
            return Err(invalid("need at least 2 players"));
        }
        if self.activity_min < 0.0
            || self.activity_max > 1.0
            || self.activity_min > self.activity_max
        {
            return Err(invalid("activity range must be within [0, 1]"));
        }
        if self.tiers.iter().any(|t| t.divisions == 0) {
            return Err(invalid("every tier needs at least one division"));
        }
        Ok(self.tiers.iter().map(|t| t.divisions).sum())
    }
    fn tier_of_div(&self, div: usize) -> usize {
        let mut acc = 0;
        for (i, t) in self.tiers.iter().enumerate() {
            acc += t.divisions;
            if div < acc {
                return i;
            }
        }
        self.tiers.len() - 1
    }
}

fn pearson(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    if x.len() < 2 {
        return 0.0;
    }
    let mx = x.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for i in 0..x.len() {
        sxy += (x[i] - mx) * (y[i] - my);
        sxx += (x[i] - mx) * (x[i] - mx);
        syy += (y[i] - my) * (y[i] - my);
    }
    if sxx == 0.0 || syy == 0.0 {
        0.0
    } else {
        sxy / (sxx * syy).sqrt()
    }
}

/// Applies one game's result to a player's visible rank.
fn apply(cfg: &LadderCfg, p: &mut Player, won: bool, top_pos: f64) {
    if p.games < cfg.placement_games {
        // Placement: visible rank snaps to the MMR anchor at the end of placements.
        if p.games + 1 == cfg.placement_games {
            let pos = ((p.mmr - cfg.mmr_floor) / cfg.division_mmr * 100.0).clamp(0.0, top_pos);
            // Placed at the start of the division.
            p.pos = (pos / 100.0).floor() * 100.0;
        }
        return;
    }
    let anchor = cfg.mmr_floor + p.pos / 100.0 * cfg.division_mmr;
    let adj = (p.mmr - anchor) * cfg.gain_per_mmr;
    if won {
        let g = (cfg.base_gain + adj).clamp(cfg.min_gain, cfg.max_gain);
        let div = (p.pos / 100.0).floor();
        let np = (p.pos + g).min(top_pos);
        if (np / 100.0).floor() > div {
            p.protect = cfg.protection_games;
            p.pos = (div + 1.0) * 100.0;
        } else {
            p.pos = np;
        }
    } else {
        let l = (cfg.base_gain - adj).clamp(cfg.min_gain, cfg.max_gain);
        let floor = (p.pos / 100.0).floor() * 100.0;
        let np = p.pos - l;
        if np < floor {
            if p.protect > 0 || floor == 0.0 {
                p.pos = floor;
            } else {
                // Demote to the top of the lower division, keeping 75 points.
                p.pos = floor - 25.0;
            }
        } else {
            p.pos = np;
        }
        p.protect = p.protect.saturating_sub(1);
    }
}

/// Order-preserving map of an MMR to an unsigned key (-0.0 is folded into +0.0,
/// so equal MMRs, as `partial_cmp` sees them, get equal keys).
fn mmr_key(x: f64) -> u64 {
    let x = if x == 0.0 { 0.0 } else { x };
    let b = x.to_bits();
    if b >> 63 == 1 {
        !b
    } else {
        b | (1 << 63)
    }
}

/// Stable LSD radix sort on the 64-bit key (11-bit digits; digits on which all
/// keys agree are skipped). Stability keeps equal MMRs in push (index) order,
/// exactly like the stable comparison sort it replaces.
fn radix_sort(v: &mut Vec<(u64, u32)>, buf: &mut Vec<(u64, u32)>) {
    const BITS: u32 = 11;
    const PASSES: usize = 6;
    const R: usize = 1 << BITS;
    if v.len() < 64 {
        v.sort_by_key(|e| e.0);
        return;
    }
    let mut hist = vec![[0usize; R]; PASSES];
    for &(k, _) in v.iter() {
        for (p, h) in hist.iter_mut().enumerate() {
            h[((k >> (p as u32 * BITS)) as usize) & (R - 1)] += 1;
        }
    }
    buf.clear();
    buf.resize(v.len(), (0, 0));
    for (p, h) in hist.iter_mut().enumerate() {
        if h.contains(&v.len()) {
            continue;
        }
        let mut sum = 0;
        for c in h.iter_mut() {
            let x = *c;
            *c = sum;
            sum += x;
        }
        let shift = p as u32 * BITS;
        for &e in v.iter() {
            let d = ((e.0 >> shift) as usize) & (R - 1);
            buf[h[d]] = e;
            h[d] += 1;
        }
        std::mem::swap(v, buf);
    }
}

/// Two distinct elements of a slice, mutably.
fn pair_mut<T>(v: &mut [T], a: usize, b: usize) -> (&mut T, &mut T) {
    debug_assert!(a != b);
    if a < b {
        let (l, r) = v.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = v.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}

/// Simulates one season with its own RNG stream.
///
/// Hot-loop notes: the matchmaking queue and the `played` flags are reused
/// across days, the queue is ordered by a stable radix sort on an
/// order-preserving integer MMR key (identical order to the original stable
/// comparison sort), match outcomes use cached `10^(skill/400)` with an exact
/// fallback near the threshold, players are updated in place, and tier
/// lookups for decay come from a precomputed table.
pub fn season(cfg: &LadderCfg, seed: u64, replica: u64) -> Result<SeasonStats> {
    let divisions = cfg.validate()?;
    let top_pos = divisions as f64 * 100.0 - 1.0;
    let tier_of: Vec<usize> = (0..divisions).map(|d| cfg.tier_of_div(d)).collect();
    let decay = cfg.decay_from_tier.map(|t| {
        let floor_of_tier: usize = cfg.tiers[..t].iter().map(|x| x.divisions).sum();
        (t, floor_of_tier as f64 * 100.0)
    });
    let mut rng = Rng::stream(seed, replica);
    let mut players: Vec<Player> = (0..cfg.players)
        .map(|_| {
            let skill = cfg.skill_mean + cfg.skill_sd * rng.normal();
            let activity =
                cfg.activity_min + (cfg.activity_max - cfg.activity_min) * rng.next_f64();
            Player {
                skill,
                activity,
                mmr: cfg.start_mmr,
                games: 0,
                pos: 0.0,
                protect: 0,
                idle: 0,
            }
        })
        .collect();
    let skill_pow: Vec<f64> = players
        .iter()
        .map(|p| 10f64.powf(p.skill / 400.0))
        .collect();
    let mut games = 0u64;
    let mut queue: Vec<(u64, u32)> = Vec::with_capacity(players.len());
    let mut scratch: Vec<(u64, u32)> = Vec::with_capacity(players.len());
    let mut played = vec![false; players.len()];
    for _day in 0..cfg.days {
        queue.clear();
        for (i, p) in players.iter().enumerate() {
            if rng.next_f64() < p.activity {
                queue.push((mmr_key(p.mmr), i as u32));
            }
        }
        radix_sort(&mut queue, &mut scratch);
        played.fill(false);
        for pair in queue.chunks_exact(2) {
            let (a, b) = (pair[0].1 as usize, pair[1].1 as usize);
            let (pa, pb) = pair_mut(&mut players, a, b);
            // Outcome: u < elo_expect(skill_a, skill_b). The ratio of cached powers
            // agrees with the exact value to ~1e-15, so it decides every draw that
            // is not within 1e-9 of the threshold; those few use the exact formula.
            let u = rng.next_f64();
            let approx = skill_pow[a] / (skill_pow[a] + skill_pow[b]);
            let a_won = if (u - approx).abs() > 1e-9 {
                u < approx
            } else {
                u < elo_expect(pa.skill, pb.skill)
            };
            let e = elo_expect(pa.mmr, pb.mmr);
            let ka = if pa.games < cfg.placement_games {
                cfg.placement_k
            } else {
                cfg.k
            };
            let kb = if pb.games < cfg.placement_games {
                cfg.placement_k
            } else {
                cfg.k
            };
            let s = if a_won { 1.0 } else { 0.0 };
            pa.mmr += ka * (s - e);
            pb.mmr -= kb * (s - e);
            apply(cfg, pa, a_won, top_pos);
            pa.games += 1;
            apply(cfg, pb, !a_won, top_pos);
            pb.games += 1;
            played[a] = true;
            played[b] = true;
            games += 1;
        }
        for (p, &pl) in players.iter_mut().zip(&played) {
            if pl {
                p.idle = 0;
            } else {
                p.idle += 1;
                if let Some((t, floor)) = decay {
                    let div = (p.pos / 100.0).floor() as usize;
                    let tier = tier_of.get(div).copied().unwrap_or(cfg.tiers.len() - 1);
                    if p.games >= cfg.placement_games && tier >= t && p.idle > cfg.decay_after_days
                    {
                        p.pos = (p.pos - cfg.decay_points).max(floor);
                    }
                }
            }
        }
    }
    let mut tier_counts = vec![0u64; cfg.tiers.len() + 1];
    let mut division_counts = vec![0u64; divisions];
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let mut lagging = 0;
    for p in &players {
        if p.games < cfg.placement_games {
            tier_counts[cfg.tiers.len()] += 1;
            continue;
        }
        let div = ((p.pos / 100.0).floor() as usize).min(divisions - 1);
        division_counts[div] += 1;
        tier_counts[tier_of[div]] += 1;
        xs.push(p.skill);
        ys.push(p.pos);
        let mmr_pos = (p.mmr - cfg.mmr_floor) / cfg.division_mmr * 100.0;
        if mmr_pos - p.pos > 200.0 {
            lagging += 1;
        }
    }
    Ok(SeasonStats {
        tier_counts,
        division_counts,
        games,
        corr_sum: pearson(&xs, &ys),
        lagging,
        replicas: 1,
    })
}

/// Runs `replicas` seasons in parallel and sums their statistics in replica
/// order (so the floating-point correlation sum is identical to a serial run).
pub fn simulate(cfg: &LadderCfg, seed: u64, replicas: u64) -> Result<SeasonStats> {
    use rayon::prelude::*;
    let divisions = cfg.validate()?;
    let seasons: Vec<SeasonStats> = (0..replicas)
        .into_par_iter()
        .map(|r| season(cfg, seed, r))
        .collect::<Result<_>>()?;
    let mut total = SeasonStats {
        tier_counts: vec![0; cfg.tiers.len() + 1],
        division_counts: vec![0; divisions],
        games: 0,
        corr_sum: 0.0,
        lagging: 0,
        replicas: 0,
    };
    for s in seasons {
        for (t, x) in total.tier_counts.iter_mut().zip(&s.tier_counts) {
            *t += x;
        }
        for (t, x) in total.division_counts.iter_mut().zip(&s.division_counts) {
            *t += x;
        }
        total.games += s.games;
        total.corr_sum += s.corr_sum;
        total.lagging += s.lagging;
        total.replicas += 1;
    }
    Ok(total)
}

#[derive(Debug, Clone, Serialize)]
pub struct TierRow {
    pub tier: String,
    pub pct: f64,
    pub target_pct: Option<f64>,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LadderReport {
    pub tiers: Vec<TierRow>,
    pub unranked_pct: f64,
    pub division_pct: Vec<f64>,
    pub games_per_replica: f64,
    pub mean_skill_rank_corr: f64,
    pub lagging_pct: f64,
    pub ok: bool,
}

pub fn report(cfg: &LadderCfg, s: &SeasonStats) -> LadderReport {
    let ranked: u64 = s.tier_counts[..cfg.tiers.len()].iter().sum();
    let total: u64 = s.tier_counts.iter().sum();
    let pct = |x: u64, of: u64| {
        if of == 0 {
            0.0
        } else {
            round(100.0 * x as f64 / of as f64, 2)
        }
    };
    let tiers: Vec<TierRow> = cfg
        .tiers
        .iter()
        .zip(&s.tier_counts)
        .map(|(t, &c)| {
            let p = pct(c, ranked);
            TierRow {
                tier: t.name.clone(),
                pct: p,
                target_pct: t.target_pct,
                ok: t
                    .target_pct
                    .is_none_or(|tp| (p - tp).abs() <= cfg.tolerance_pct),
            }
        })
        .collect();
    let ok = tiers.iter().all(|t| t.ok);
    LadderReport {
        ok,
        tiers,
        unranked_pct: pct(s.tier_counts[cfg.tiers.len()], total),
        division_pct: s.division_counts.iter().map(|&c| pct(c, ranked)).collect(),
        games_per_replica: round(s.games as f64 / s.replicas.max(1) as f64, 1),
        mean_skill_rank_corr: round(s.corr_sum / s.replicas.max(1) as f64, 4),
        lagging_pct: pct(s.lagging, ranked),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LadderCfg {
        let mut c: LadderCfg = toml::from_str(
            r#"
            players = 600
            days = 40
            [[tiers]]
            name = "Low"
            [[tiers]]
            name = "Mid"
            [[tiers]]
            name = "High"
            "#,
        )
        .unwrap();
        c.decay_from_tier = Some(2);
        c
    }

    /// The original serial implementation (per-day allocation, stable sort,
    /// player clones), kept to prove the optimised simulator is identical.
    mod reference {
        use super::super::*;

        /// Simulates one season with its own RNG stream.
        pub fn season_reference(cfg: &LadderCfg, seed: u64, replica: u64) -> Result<SeasonStats> {
            let divisions = cfg.validate()?;
            let top_pos = divisions as f64 * 100.0 - 1.0;
            let mut rng = Rng::stream(seed, replica);
            let mut players: Vec<Player> = (0..cfg.players)
                .map(|_| {
                    let skill = cfg.skill_mean + cfg.skill_sd * rng.normal();
                    let activity =
                        cfg.activity_min + (cfg.activity_max - cfg.activity_min) * rng.next_f64();
                    Player {
                        skill,
                        activity,
                        mmr: cfg.start_mmr,
                        games: 0,
                        pos: 0.0,
                        protect: 0,
                        idle: 0,
                    }
                })
                .collect();
            let mut games = 0u64;
            for _day in 0..cfg.days {
                let mut queue: Vec<(f64, usize)> = Vec::new();
                for (i, p) in players.iter().enumerate() {
                    if rng.next_f64() < p.activity {
                        queue.push((p.mmr, i));
                    }
                }
                queue.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                let mut played = vec![false; players.len()];
                for pair in queue.chunks(2) {
                    if pair.len() < 2 {
                        break;
                    }
                    let (a, b) = (pair[0].1, pair[1].1);
                    let p_true = elo_expect(players[a].skill, players[b].skill);
                    let a_won = rng.next_f64() < p_true;
                    let e = elo_expect(players[a].mmr, players[b].mmr);
                    let ka = if players[a].games < cfg.placement_games {
                        cfg.placement_k
                    } else {
                        cfg.k
                    };
                    let kb = if players[b].games < cfg.placement_games {
                        cfg.placement_k
                    } else {
                        cfg.k
                    };
                    let s = if a_won { 1.0 } else { 0.0 };
                    players[a].mmr += ka * (s - e);
                    players[b].mmr -= kb * (s - e);
                    let pa = players[a].clone();
                    let mut pa = pa;
                    apply(cfg, &mut pa, a_won, top_pos);
                    pa.games += 1;
                    players[a] = pa;
                    let mut pb = players[b].clone();
                    apply(cfg, &mut pb, !a_won, top_pos);
                    pb.games += 1;
                    players[b] = pb;
                    played[a] = true;
                    played[b] = true;
                    games += 1;
                }
                for (i, p) in players.iter_mut().enumerate() {
                    if played[i] {
                        p.idle = 0;
                    } else {
                        p.idle += 1;
                        if let Some(t) = cfg.decay_from_tier {
                            let div = (p.pos / 100.0).floor() as usize;
                            if p.games >= cfg.placement_games
                                && cfg.tier_of_div(div) >= t
                                && p.idle > cfg.decay_after_days
                            {
                                let floor_of_tier: usize =
                                    cfg.tiers[..t].iter().map(|x| x.divisions).sum();
                                p.pos =
                                    (p.pos - cfg.decay_points).max(floor_of_tier as f64 * 100.0);
                            }
                        }
                    }
                }
            }
            let mut tier_counts = vec![0u64; cfg.tiers.len() + 1];
            let mut division_counts = vec![0u64; divisions];
            let mut xs = Vec::new();
            let mut ys = Vec::new();
            let mut lagging = 0;
            for p in &players {
                if p.games < cfg.placement_games {
                    tier_counts[cfg.tiers.len()] += 1;
                    continue;
                }
                let div = ((p.pos / 100.0).floor() as usize).min(divisions - 1);
                division_counts[div] += 1;
                tier_counts[cfg.tier_of_div(div)] += 1;
                xs.push(p.skill);
                ys.push(p.pos);
                let mmr_pos = (p.mmr - cfg.mmr_floor) / cfg.division_mmr * 100.0;
                if mmr_pos - p.pos > 200.0 {
                    lagging += 1;
                }
            }
            Ok(SeasonStats {
                tier_counts,
                division_counts,
                games,
                corr_sum: pearson(&xs, &ys),
                lagging,
                replicas: 1,
            })
        }

        /// Runs `replicas` seasons and sums their statistics (replica order).
        pub fn simulate_reference(
            cfg: &LadderCfg,
            seed: u64,
            replicas: u64,
        ) -> Result<SeasonStats> {
            let divisions = cfg.validate()?;
            let mut total = SeasonStats {
                tier_counts: vec![0; cfg.tiers.len() + 1],
                division_counts: vec![0; divisions],
                games: 0,
                corr_sum: 0.0,
                lagging: 0,
                replicas: 0,
            };
            for r in 0..replicas {
                let s = season_reference(cfg, seed, r)?;
                for (t, x) in total.tier_counts.iter_mut().zip(&s.tier_counts) {
                    *t += x;
                }
                for (t, x) in total.division_counts.iter_mut().zip(&s.division_counts) {
                    *t += x;
                }
                total.games += s.games;
                total.corr_sum += s.corr_sum;
                total.lagging += s.lagging;
                total.replicas += 1;
            }
            Ok(total)
        }
    }

    #[test]
    fn radix_sort_matches_stable_sort() {
        let mut rng = Rng::new(3);
        let vals: Vec<f64> = (0..5000)
            .map(|i| match i % 7 {
                0 => 1200.0,
                1 => -rng.next_f64() * 50.0,
                2 => 0.0,
                3 => -0.0,
                _ => 900.0 + 700.0 * rng.next_f64(),
            })
            .collect();
        let mut want: Vec<(f64, u32)> = vals
            .iter()
            .enumerate()
            .map(|(i, &x)| (x, i as u32))
            .collect();
        want.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut got: Vec<(u64, u32)> = vals
            .iter()
            .enumerate()
            .map(|(i, &x)| (mmr_key(x), i as u32))
            .collect();
        radix_sort(&mut got, &mut Vec::new());
        assert_eq!(
            got.iter().map(|e| e.1).collect::<Vec<_>>(),
            want.iter().map(|e| e.1).collect::<Vec<_>>()
        );
    }

    #[test]
    fn optimised_simulator_matches_reference() {
        let mut c = cfg();
        c.players = 301;
        for seed in [1u64, 2] {
            assert_eq!(
                simulate(&c, seed, 3).unwrap(),
                reference::simulate_reference(&c, seed, 3).unwrap()
            );
        }
        c.decay_from_tier = None;
        assert_eq!(
            simulate(&c, 4, 2).unwrap(),
            reference::simulate_reference(&c, 4, 2).unwrap()
        );
    }

    #[test]
    fn season_is_deterministic_and_conserves_players() {
        let c = cfg();
        let a = simulate(&c, 5, 3).unwrap();
        let b = simulate(&c, 5, 3).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.tier_counts.iter().sum::<u64>(), 600 * 3);
        let r = report(&c, &a);
        assert!(r.mean_skill_rank_corr > 0.5, "{}", r.mean_skill_rank_corr);
    }

    #[test]
    fn promotion_protection_and_demotion() {
        let c = cfg();
        let mut p = Player {
            skill: 0.0,
            activity: 1.0,
            mmr: c.mmr_floor + 2.0 * c.division_mmr,
            games: 50,
            pos: 195.0,
            protect: 0,
            idle: 0,
        };
        apply(&c, &mut p, true, 1199.0);
        assert_eq!(p.pos, 200.0);
        assert_eq!(p.protect, c.protection_games);
        apply(&c, &mut p, false, 1199.0);
        assert_eq!(p.pos, 200.0, "protected loss keeps the division");
        p.protect = 0;
        apply(&c, &mut p, false, 1199.0);
        assert_eq!(p.pos, 175.0, "unprotected loss at 0 demotes");
    }
}
