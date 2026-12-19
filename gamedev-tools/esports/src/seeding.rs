//! Seeding fairness: Monte Carlo of single-elimination outcomes from Elo
//! ratings (best-of-N series), compared across seeding methods — standard
//! (1 vs N), random draw, protected top seeds, and a given manual seeding.

use crate::bracket::seed_order;
use crate::common::{elo_expect, invalid, round, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Team {
    pub name: String,
    pub rating: f64,
    /// Manual seed for the `given` method.
    #[serde(default)]
    pub seed: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Field {
    pub teams: Vec<Team>,
    #[serde(default = "one")]
    pub best_of: u32,
    /// Best-of for the final (defaults to best_of).
    #[serde(default)]
    pub final_best_of: Option<u32>,
    /// Seeds kept fixed by the `protected` method.
    #[serde(default = "four")]
    pub protected: usize,
}

fn one() -> u32 {
    1
}
fn four() -> usize {
    4
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Standard,
    Random,
    Protected,
    Given,
}

impl Method {
    pub fn parse(s: &str) -> Result<Method> {
        Ok(match s {
            "standard" => Method::Standard,
            "random" => Method::Random,
            "protected" => Method::Protected,
            "given" => Method::Given,
            _ => return Err(invalid(format!("unknown method {s:?}"))),
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Method::Standard => "standard",
            Method::Random => "random",
            Method::Protected => "protected",
            Method::Given => "given",
        }
    }
    fn salt(self) -> u64 {
        match self {
            Method::Standard => 0x51,
            Method::Random => 0x52,
            Method::Protected => 0x53,
            Method::Given => 0x54,
        }
    }
}

/// Probability of winning a best-of-`bo` series with per-game probability `p`.
pub fn series(p: f64, bo: u32) -> f64 {
    let need = bo / 2 + 1;
    let mut total = 0.0;
    let mut binom = 1.0;
    for j in 0..need {
        if j > 0 {
            binom = binom * (need - 1 + j) as f64 / j as f64;
        }
        total += binom * p.powi(need as i32) * (1.0 - p).powi(j as i32);
    }
    total
}

/// Teams sorted by rating (desc, then name); index = rating rank.
pub fn sorted_teams(f: &Field) -> Result<Vec<Team>> {
    if f.teams.len() < 2 {
        return Err(invalid("need at least 2 teams"));
    }
    if f.best_of.is_multiple_of(2) || f.final_best_of.is_some_and(|b| b.is_multiple_of(2)) {
        return Err(invalid("best_of must be odd"));
    }
    let mut t = f.teams.clone();
    t.sort_by(|a, b| b.rating.total_cmp(&a.rating).then(a.name.cmp(&b.name)));
    Ok(t)
}

/// Raw Monte Carlo counts per team (rating order).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Counts {
    pub win: Vec<u64>,
    pub finals: Vec<u64>,
    pub top4: Vec<u64>,
    pub series_won: Vec<u64>,
}

const BYE: u32 = u32::MAX;

/// Team index per seed (0-based) for the deterministic part of a method:
/// rating order for standard/random/protected, the manual seeds for `given`.
fn base_seeds(method: Method, teams: &[Team]) -> Result<Vec<u32>> {
    let n = teams.len();
    if method != Method::Given {
        return Ok((0..n as u32).collect());
    }
    let mut v: Vec<Option<u32>> = vec![None; n];
    for (i, t) in teams.iter().enumerate() {
        let s = t
            .seed
            .ok_or_else(|| invalid(format!("{} has no seed for the given method", t.name)))?;
        if s == 0 || s > n || v[s - 1].is_some() {
            return Err(invalid(format!("bad or duplicate seed {s}")));
        }
        v[s - 1] = Some(i as u32);
    }
    Ok(v.into_iter().map(|x| x.unwrap()).collect())
}

/// Precomputed single-elimination simulator: series-probability tables
/// (identical values to computing `series(elo_expect(..))` per match), a
/// bracket-position table and reusable buffers, so a trial allocates nothing.
struct Sim {
    n: usize,
    size: usize,
    rounds: usize,
    method: Method,
    protected: usize,
    /// Bracket position -> seed number (1-based; > n is a bye).
    order: Vec<usize>,
    base: Vec<u32>,
    /// Row-major n x n probability that row beats column in a series.
    p_round: Vec<f64>,
    p_final: Vec<f64>,
}

impl Sim {
    fn new(f: &Field, method: Method) -> Result<Sim> {
        let teams = sorted_teams(f)?;
        let n = teams.len();
        let size = n.next_power_of_two();
        let table = |bo: u32| {
            let mut t = vec![0.0; n * n];
            for a in 0..n {
                for b in 0..n {
                    t[a * n + b] = series(elo_expect(teams[a].rating, teams[b].rating), bo);
                }
            }
            t
        };
        Ok(Sim {
            n,
            size,
            rounds: size.trailing_zeros() as usize,
            method,
            protected: f.protected.min(n),
            order: seed_order(size),
            base: base_seeds(method, &teams)?,
            p_round: table(f.best_of),
            p_final: table(f.final_best_of.unwrap_or(f.best_of)),
        })
    }

    /// Runs trials `range`, adding into `c` = [win | finals | top4 | series_won] (4 * n).
    fn run(&self, seed: u64, range: std::ops::Range<u64>, c: &mut [u64]) {
        let n = self.n;
        let (win, rest) = c.split_at_mut(n);
        let (finals, rest) = rest.split_at_mut(n);
        let (top4, series_won) = rest.split_at_mut(n);
        let mut seeds = self.base.clone();
        let mut alive = vec![BYE; self.size];
        for trial in range {
            let mut rng = Rng::stream(seed ^ self.method.salt(), trial);
            seeds.copy_from_slice(&self.base);
            match self.method {
                Method::Random => rng.shuffle(&mut seeds),
                Method::Protected => rng.shuffle(&mut seeds[self.protected..]),
                Method::Standard | Method::Given => {}
            }
            for (slot, &s) in alive.iter_mut().zip(&self.order) {
                *slot = if s <= n { seeds[s - 1] } else { BYE };
            }
            let mut len = self.size;
            for r in 1..=self.rounds {
                let live = &alive[..len];
                if r == self.rounds - 1 || (self.rounds == 1 && r == 1) {
                    for &x in live.iter().filter(|&&x| x != BYE) {
                        top4[x as usize] += 1;
                    }
                }
                if r == self.rounds {
                    for &x in live.iter().filter(|&&x| x != BYE) {
                        finals[x as usize] += 1;
                    }
                }
                let table = if r == self.rounds {
                    &self.p_final
                } else {
                    &self.p_round
                };
                for i in 0..len / 2 {
                    let (a, b) = (alive[2 * i], alive[2 * i + 1]);
                    alive[i] = if a == BYE {
                        b
                    } else if b == BYE {
                        a
                    } else {
                        let w = if rng.next_f64() < table[a as usize * n + b as usize] {
                            a
                        } else {
                            b
                        };
                        series_won[w as usize] += 1;
                        w
                    };
                }
                len /= 2;
            }
            if alive[0] != BYE {
                win[alive[0] as usize] += 1;
            }
        }
    }
}

/// Trials per parallel work unit (results are integer counts, so the sum is
/// independent of how chunks are scheduled).
const CHUNK: u64 = 4096;

/// Monte Carlo over `trials` brackets. Trial `t` uses its own RNG stream, so
/// results do not depend on evaluation order; chunks run in parallel.
pub fn simulate(f: &Field, method: Method, trials: u64, seed: u64) -> Result<Counts> {
    use rayon::prelude::*;
    let sim = Sim::new(f, method)?;
    let n = sim.n;
    let chunks = trials.div_ceil(CHUNK);
    let total = (0..chunks)
        .into_par_iter()
        .map(|k| {
            let mut c = vec![0u64; 4 * n];
            sim.run(seed, k * CHUNK..((k + 1) * CHUNK).min(trials), &mut c);
            c
        })
        .reduce(
            || vec![0u64; 4 * n],
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(&b) {
                    *x += y;
                }
                a
            },
        );
    Ok(Counts {
        win: total[..n].to_vec(),
        finals: total[n..2 * n].to_vec(),
        top4: total[2 * n..3 * n].to_vec(),
        series_won: total[3 * n..].to_vec(),
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamRow {
    pub name: String,
    pub rating: f64,
    pub p_win: f64,
    pub p_final: f64,
    pub p_top4: f64,
    pub exp_series_won: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MethodReport {
    pub method: String,
    pub trials: u64,
    pub teams: Vec<TeamRow>,
    pub p_favourite_wins: f64,
    /// Spearman correlation between rating rank and title probability.
    pub rank_correlation: f64,
    /// Pairs (stronger, weaker) where the weaker team has a clearly higher title chance.
    pub monotonicity_violations: Vec<(String, String)>,
    /// Largest |p_win - p_win under a random draw| (filled in when `random` is compared).
    pub max_advantage_vs_random: Option<f64>,
}

pub fn report(
    f: &Field,
    method: Method,
    c: &Counts,
    trials: u64,
    tol: f64,
) -> Result<MethodReport> {
    let teams = sorted_teams(f)?;
    let t = trials.max(1) as f64;
    let rows: Vec<TeamRow> = teams
        .iter()
        .enumerate()
        .map(|(i, tm)| TeamRow {
            name: tm.name.clone(),
            rating: tm.rating,
            p_win: round(c.win[i] as f64 / t, 5),
            p_final: round(c.finals[i] as f64 / t, 5),
            p_top4: round(c.top4[i] as f64 / t, 5),
            exp_series_won: round(c.series_won[i] as f64 / t, 4),
        })
        .collect();
    let n = rows.len();
    let mut viol = Vec::new();
    for i in 0..n {
        for j in i + 1..n {
            if rows[i].rating <= rows[j].rating {
                continue;
            }
            let (pi, pj) = (c.win[i] as f64 / t, c.win[j] as f64 / t);
            let se = ((pi * (1.0 - pi) + pj * (1.0 - pj)) / t).sqrt();
            if pj - pi > tol.max(3.0 * se) {
                viol.push((rows[i].name.clone(), rows[j].name.clone()));
            }
        }
    }
    // Spearman between rank (0..n) and p_win rank (ties averaged by stable order).
    let mut by_p: Vec<usize> = (0..n).collect();
    by_p.sort_by(|&a, &b| c.win[b].cmp(&c.win[a]).then(a.cmp(&b)));
    let mut rank_p = vec![0.0; n];
    for (k, &i) in by_p.iter().enumerate() {
        rank_p[i] = k as f64;
    }
    let d2: f64 = (0..n).map(|i| (i as f64 - rank_p[i]).powi(2)).sum();
    let nn = n as f64;
    let rho = if n > 1 {
        1.0 - 6.0 * d2 / (nn * (nn * nn - 1.0))
    } else {
        1.0
    };
    Ok(MethodReport {
        method: method.name().into(),
        trials,
        p_favourite_wins: rows[0].p_win,
        teams: rows,
        rank_correlation: round(rho, 4),
        monotonicity_violations: viol,
        max_advantage_vs_random: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(n: usize) -> Field {
        Field {
            teams: (0..n)
                .map(|i| Team {
                    name: format!("T{i:02}"),
                    rating: 2000.0 - 40.0 * i as f64,
                    seed: Some(n - i),
                })
                .collect(),
            best_of: 3,
            final_best_of: Some(5),
            protected: 4,
        }
    }

    /// The original straightforward implementation (string-keyed maps, per-match
    /// probability computation, per-trial allocation), kept to prove the optimised
    /// simulator returns identical counts.
    mod reference {
        use super::super::*;
        use std::collections::HashMap;

        /// Seed list (team index per seed, 0-based) for one trial.
        fn seeds_for(
            method: Method,
            teams: &[Team],
            protected: usize,
            rng: &mut Rng,
        ) -> Result<Vec<String>> {
            let n = teams.len();
            let mut names: Vec<String> = teams.iter().map(|t| t.name.clone()).collect();
            match method {
                Method::Standard => {}
                Method::Random => rng.shuffle(&mut names),
                Method::Protected => {
                    let k = protected.min(n);
                    rng.shuffle(&mut names[k..]);
                }
                Method::Given => {
                    let mut v: Vec<Option<String>> = vec![None; n];
                    for t in teams {
                        let s = t.seed.ok_or_else(|| {
                            invalid(format!("{} has no seed for the given method", t.name))
                        })?;
                        if s == 0 || s > n || v[s - 1].is_some() {
                            return Err(invalid(format!("bad or duplicate seed {s}")));
                        }
                        v[s - 1] = Some(t.name.clone());
                    }
                    names = v.into_iter().map(|x| x.unwrap()).collect();
                }
            }
            Ok(names)
        }

        /// Monte Carlo over `trials` brackets. Trial `t` uses its own RNG stream, so
        /// results do not depend on evaluation order.
        pub fn simulate_reference(
            f: &Field,
            method: Method,
            trials: u64,
            seed: u64,
        ) -> Result<Counts> {
            let teams = sorted_teams(f)?;
            let n = teams.len();
            let size = n.next_power_of_two();
            let rounds = size.trailing_zeros() as usize;
            let order = seed_order(size);
            let rating: HashMap<String, f64> =
                teams.iter().map(|t| (t.name.clone(), t.rating)).collect();
            let index: HashMap<String, usize> = teams
                .iter()
                .enumerate()
                .map(|(i, t)| (t.name.clone(), i))
                .collect();
            let mut counts: HashMap<String, [u64; 4]> = HashMap::new();
            for trial in 0..trials {
                let mut rng = Rng::stream(seed ^ method.salt(), trial);
                let seeds = seeds_for(method, &teams, f.protected, &mut rng)?;
                let mut alive: Vec<Option<String>> = order
                    .iter()
                    .map(|&s| {
                        if s <= n {
                            Some(seeds[s - 1].clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                for r in 1..=rounds {
                    if r == rounds - 1 || (rounds == 1 && r == 1) {
                        for x in alive.iter().flatten() {
                            counts.entry(x.clone()).or_default()[2] += 1;
                        }
                    }
                    if r == rounds {
                        for x in alive.iter().flatten() {
                            counts.entry(x.clone()).or_default()[1] += 1;
                        }
                    }
                    let bo = if r == rounds {
                        f.final_best_of.unwrap_or(f.best_of)
                    } else {
                        f.best_of
                    };
                    let mut next = Vec::new();
                    for pair in alive.chunks(2) {
                        let w = match (&pair[0], &pair[1]) {
                            (Some(a), Some(b)) => {
                                let p = series(elo_expect(rating[a], rating[b]), bo);
                                let w = if rng.next_f64() < p {
                                    a.clone()
                                } else {
                                    b.clone()
                                };
                                counts.entry(w.clone()).or_default()[3] += 1;
                                Some(w)
                            }
                            (Some(a), None) => Some(a.clone()),
                            (None, Some(b)) => Some(b.clone()),
                            (None, None) => None,
                        };
                        next.push(w);
                    }
                    alive = next;
                }
                if let Some(Some(c)) = alive.first() {
                    counts.entry(c.clone()).or_default()[0] += 1;
                }
            }
            let mut out = Counts {
                win: vec![0; n],
                finals: vec![0; n],
                top4: vec![0; n],
                series_won: vec![0; n],
            };
            for (name, c) in counts {
                let i = index[&name];
                out.win[i] = c[0];
                out.finals[i] = c[1];
                out.top4[i] = c[2];
                out.series_won[i] = c[3];
            }
            Ok(out)
        }
    }

    #[test]
    fn optimised_simulator_matches_reference() {
        let f = field(13);
        for m in [
            Method::Standard,
            Method::Random,
            Method::Protected,
            Method::Given,
        ] {
            for trials in [1u64, 4097, 9000] {
                let fast = simulate(&f, m, trials, 21).unwrap();
                let slow = reference::simulate_reference(&f, m, trials, 21).unwrap();
                assert_eq!(fast, slow, "{m:?} {trials}");
            }
        }
    }

    #[test]
    fn series_probability() {
        assert!((series(0.5, 5) - 0.5).abs() < 1e-12);
        assert!((series(0.6, 1) - 0.6).abs() < 1e-12);
        assert!((series(0.6, 3) - 0.648).abs() < 1e-12);
        assert!(series(0.6, 7) > series(0.6, 5));
    }

    #[test]
    fn counts_are_consistent_and_deterministic() {
        let f = field(12);
        let a = simulate(&f, Method::Standard, 2000, 9).unwrap();
        let b = simulate(&f, Method::Standard, 2000, 9).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.win.iter().sum::<u64>(), 2000);
        assert_eq!(a.finals.iter().sum::<u64>(), 4000);
        assert_eq!(a.top4.iter().sum::<u64>(), 8000);
        // 12 teams in a 16 bracket: 11 series per trial.
        assert_eq!(a.series_won.iter().sum::<u64>(), 11 * 2000);
        let r = report(&f, Method::Standard, &a, 2000, 0.01).unwrap();
        assert!(r.monotonicity_violations.is_empty());
        assert!(r.rank_correlation > 0.8);
    }

    #[test]
    fn reversed_manual_seeding_is_flagged() {
        let mut f = field(8);
        // Unfair manual seeding: the favourite shares a half with #3-#5 while #2 gets the weak half.
        for (i, s) in [1usize, 2, 8, 4, 5, 7, 3, 6].iter().enumerate() {
            f.teams[i].seed = Some(*s);
            f.teams[i].rating = 2000.0 - 15.0 * i as f64;
        }
        let c = simulate(&f, Method::Given, 100_000, 1).unwrap();
        let r = report(&f, Method::Given, &c, 100_000, 0.005).unwrap();
        assert!(
            !r.monotonicity_violations.is_empty(),
            "{:?}",
            r.teams.iter().map(|t| t.p_win).collect::<Vec<_>>()
        );
    }
}
