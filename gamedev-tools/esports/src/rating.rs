//! Rating systems compared on one match history: Elo, Glicko-2 (rating
//! periods, composite team opponents) and a TrueSkill-style Gaussian team
//! update with a draw margin. Each match is predicted *before* it updates
//! the ratings; log loss, Brier score, accuracy and calibration buckets are
//! reported per system.

use crate::common::{invalid, norm_cdf, norm_pdf, round, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    A,
    B,
    Draw,
}

impl Outcome {
    fn score_a(self) -> f64 {
        match self {
            Outcome::A => 1.0,
            Outcome::B => 0.0,
            Outcome::Draw => 0.5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchIn {
    pub a: Vec<String>,
    pub b: Vec<String>,
    pub winner: Outcome,
    /// Rating period (Glicko-2); non-decreasing. Defaults to 0.
    #[serde(default)]
    pub period: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct History {
    pub matches: Vec<MatchIn>,
    /// Hidden skills when the history is synthetic (for correlation reports).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub true_skill: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub elo_k: f64,
    pub glicko_tau: f64,
    pub ts_beta: f64,
    pub ts_tau: f64,
    pub ts_draw_margin: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            elo_k: 24.0,
            glicko_tau: 0.5,
            ts_beta: 25.0 / 6.0,
            ts_tau: 25.0 / 300.0,
            ts_draw_margin: 0.5,
        }
    }
}

/// Structural problems with a history (player on both sides, empty team, period going back).
pub fn validate(h: &History) -> Vec<String> {
    let mut v = Vec::new();
    let mut last = 0;
    for (i, m) in h.matches.iter().enumerate() {
        if m.a.is_empty() || m.b.is_empty() {
            v.push(format!("match {}: empty team", i + 1));
        }
        for p in &m.a {
            if m.b.contains(p) {
                v.push(format!("match {}: {p} plays on both sides", i + 1));
            }
        }
        let mut all: Vec<&String> = m.a.iter().chain(&m.b).collect();
        all.sort();
        if all.windows(2).any(|w| w[0] == w[1]) {
            v.push(format!("match {}: player listed twice", i + 1));
        }
        if m.period < last {
            v.push(format!("match {}: period {} after {last}", i + 1, m.period));
        }
        last = m.period;
    }
    v
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub lo: f64,
    pub hi: f64,
    pub n: usize,
    pub mean_pred: f64,
    pub observed: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub system: String,
    pub n: usize,
    pub log_loss: f64,
    pub brier: f64,
    pub accuracy: f64,
    pub ece: f64,
    pub calibration: Vec<Bucket>,
    pub top: Vec<(String, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_spearman: Option<f64>,
}

#[derive(Default)]
struct Acc {
    n: usize,
    ll: f64,
    brier: f64,
    correct: usize,
    decisive: usize,
    buckets: Vec<(usize, f64, f64)>,
}

impl Acc {
    fn new(bins: usize) -> Self {
        Acc {
            buckets: vec![(0, 0.0, 0.0); bins],
            ..Default::default()
        }
    }
    fn add(&mut self, p: f64, y: f64) {
        let p = p.clamp(1e-9, 1.0 - 1e-9);
        self.n += 1;
        self.ll -= y * p.ln() + (1.0 - y) * (1.0 - p).ln();
        self.brier += (p - y) * (p - y);
        if y != 0.5 {
            self.decisive += 1;
            if (p > 0.5) == (y > 0.5) {
                self.correct += 1;
            }
        }
        let bins = self.buckets.len();
        let k = ((p * bins as f64) as usize).min(bins - 1);
        self.buckets[k].0 += 1;
        self.buckets[k].1 += p;
        self.buckets[k].2 += y;
    }
    fn finish(&self, system: &str, top: Vec<(String, f64)>, rho: Option<f64>) -> Metrics {
        let bins = self.buckets.len();
        let n = self.n.max(1) as f64;
        let mut ece = 0.0;
        let calibration = self
            .buckets
            .iter()
            .enumerate()
            .map(|(k, &(c, sp, sy))| {
                let (mp, ob) = if c > 0 {
                    (sp / c as f64, sy / c as f64)
                } else {
                    (0.0, 0.0)
                };
                ece += c as f64 / n * (mp - ob).abs();
                Bucket {
                    lo: k as f64 / bins as f64,
                    hi: (k + 1) as f64 / bins as f64,
                    n: c,
                    mean_pred: round(mp, 4),
                    observed: round(ob, 4),
                }
            })
            .collect();
        Metrics {
            system: system.into(),
            n: self.n,
            log_loss: round(self.ll / n, 5),
            brier: round(self.brier / n, 5),
            accuracy: round(self.correct as f64 / self.decisive.max(1) as f64, 4),
            ece: round(ece, 5),
            calibration,
            top,
            skill_spearman: rho.map(|r| round(r, 4)),
        }
    }
}

const GLICKO_SCALE: f64 = 173.7178;

#[derive(Clone, Copy)]
struct G2 {
    mu: f64,
    phi: f64,
    sigma: f64,
}

fn g(phi: f64) -> f64 {
    1.0 / (1.0 + 3.0 * phi * phi / (std::f64::consts::PI * std::f64::consts::PI)).sqrt()
}

/// One Glicko-2 rating-period update (Glickman's algorithm with the Illinois root finder).
fn glicko_update(p: G2, games: &[(f64, f64, f64)], tau: f64) -> G2 {
    if games.is_empty() {
        return G2 {
            phi: (p.phi * p.phi + p.sigma * p.sigma).sqrt(),
            ..p
        };
    }
    let mut v_inv = 0.0;
    let mut dsum = 0.0;
    for &(mu_j, phi_j, s) in games {
        let gj = g(phi_j);
        let e = 1.0 / (1.0 + (-gj * (p.mu - mu_j)).exp());
        v_inv += gj * gj * e * (1.0 - e);
        dsum += gj * (s - e);
    }
    let v = 1.0 / v_inv;
    let delta = v * dsum;
    let a = (p.sigma * p.sigma).ln();
    let f = |x: f64| {
        let ex = x.exp();
        let d = p.phi * p.phi + v + ex;
        ex * (delta * delta - p.phi * p.phi - v - ex) / (2.0 * d * d) - (x - a) / (tau * tau)
    };
    let mut big_a = a;
    let mut big_b = if delta * delta > p.phi * p.phi + v {
        (delta * delta - p.phi * p.phi - v).ln()
    } else {
        let mut k = 1.0;
        while f(a - k * tau) < 0.0 {
            k += 1.0;
        }
        a - k * tau
    };
    let (mut fa, mut fb) = (f(big_a), f(big_b));
    let mut iter = 0;
    while (big_b - big_a).abs() > 1e-6 && iter < 100 {
        let c = big_a + (big_a - big_b) * fa / (fb - fa);
        let fc = f(c);
        if fc * fb <= 0.0 {
            big_a = big_b;
            fa = fb;
        } else {
            fa /= 2.0;
        }
        big_b = c;
        fb = fc;
        iter += 1;
    }
    let sigma = (big_a / 2.0).exp();
    let phi_star = (p.phi * p.phi + sigma * sigma).sqrt();
    let phi = 1.0 / (1.0 / (phi_star * phi_star) + 1.0 / v).sqrt();
    let mu = p.mu + phi * phi * dsum;
    G2 { mu, phi, sigma }
}

/// TrueSkill v/w functions for a win (`draw = false`) or a draw, given t and margin eps.
fn ts_vw(t: f64, eps: f64, draw: bool) -> (f64, f64) {
    if !draw {
        let x = t - eps;
        let den = norm_cdf(x).max(1e-12);
        let v = norm_pdf(x) / den;
        (v, v * (v + x))
    } else {
        let (a, b) = (-eps - t, eps - t);
        let den = (norm_cdf(b) - norm_cdf(a)).max(1e-12);
        let v = (norm_pdf(a) - norm_pdf(b)) / den;
        let w = v * v + (b * norm_pdf(b) - a * norm_pdf(a)) / den;
        (v, w)
    }
}

fn spearman(x: &[f64], y: &[f64]) -> f64 {
    let rank = |v: &[f64]| {
        let mut idx: Vec<usize> = (0..v.len()).collect();
        idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
        let mut r = vec![0.0; v.len()];
        for (k, &i) in idx.iter().enumerate() {
            r[i] = k as f64;
        }
        r
    };
    let (rx, ry) = (rank(x), rank(y));
    let n = x.len() as f64;
    let mx = rx.iter().sum::<f64>() / n;
    let my = ry.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let (mut dx, mut dy) = (0.0, 0.0);
    for i in 0..x.len() {
        num += (rx[i] - mx) * (ry[i] - my);
        dx += (rx[i] - mx).powi(2);
        dy += (ry[i] - my).powi(2);
    }
    if dx == 0.0 || dy == 0.0 {
        0.0
    } else {
        num / (dx * dy).sqrt()
    }
}

/// Runs every system over the history; metrics skip the first `warmup` matches.
pub fn evaluate(
    h: &History,
    prm: Params,
    warmup: usize,
    bins: usize,
    top_n: usize,
) -> Result<Vec<Metrics>> {
    if h.matches.is_empty() {
        return Err(invalid("history has no matches"));
    }
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    for m in &h.matches {
        for p in m.a.iter().chain(&m.b) {
            let k = ids.len();
            ids.entry(p.as_str()).or_insert(k);
        }
    }
    let names: Vec<&str> = {
        let mut v = vec![""; ids.len()];
        for (k, &i) in &ids {
            v[i] = k;
        }
        v
    };
    let np = names.len();
    let side = |v: &[String]| v.iter().map(|p| ids[p.as_str()]).collect::<Vec<usize>>();
    let mut elo = vec![1500.0f64; np];
    let mut gl = vec![
        G2 {
            mu: 0.0,
            phi: 350.0 / GLICKO_SCALE,
            sigma: 0.06
        };
        np
    ];
    let mut ts: Vec<(f64, f64)> = vec![(25.0, 25.0 / 3.0); np];
    let mut acc = [
        Acc::new(bins),
        Acc::new(bins),
        Acc::new(bins),
        Acc::new(bins),
    ];
    let mut period_games: Vec<Vec<(f64, f64, f64)>> = vec![Vec::new(); np];
    let mut cur_period = h.matches[0].period;
    let flush = |gl: &mut Vec<G2>, pg: &mut Vec<Vec<(f64, f64, f64)>>| {
        for i in 0..gl.len() {
            gl[i] = glicko_update(gl[i], &pg[i], prm.glicko_tau);
            pg[i].clear();
        }
    };
    for (mi, m) in h.matches.iter().enumerate() {
        if m.period != cur_period {
            for _ in cur_period..m.period.max(cur_period + 1) {
                flush(&mut gl, &mut period_games);
            }
            cur_period = m.period;
        }
        let (a, b) = (side(&m.a), side(&m.b));
        let y = m.winner.score_a();
        let mean = |v: &[usize], f: &dyn Fn(usize) -> f64| {
            v.iter().map(|&i| f(i)).sum::<f64>() / v.len() as f64
        };
        // Elo: team rating = mean of players.
        let ra = mean(&a, &|i| elo[i]);
        let rb = mean(&b, &|i| elo[i]);
        let pe = crate::common::elo_expect(ra, rb);
        // Glicko-2: composite opponents.
        let (ma, mb) = (mean(&a, &|i| gl[i].mu), mean(&b, &|i| gl[i].mu));
        let pa = mean(&a, &|i| gl[i].phi * gl[i].phi).sqrt();
        let pb = mean(&b, &|i| gl[i].phi * gl[i].phi).sqrt();
        let pg = 1.0 / (1.0 + (-g((pa * pa + pb * pb).sqrt()) * (ma - mb)).exp());
        // TrueSkill-style.
        for &i in a.iter().chain(&b) {
            ts[i].1 = (ts[i].1 * ts[i].1 + prm.ts_tau * prm.ts_tau).sqrt();
        }
        let tmu_a: f64 = a.iter().map(|&i| ts[i].0).sum();
        let tmu_b: f64 = b.iter().map(|&i| ts[i].0).sum();
        let var = |v: &[usize]| v.iter().map(|&i| ts[i].1 * ts[i].1).sum::<f64>();
        let c2 = var(&a) + var(&b) + (a.len() + b.len()) as f64 * prm.ts_beta * prm.ts_beta;
        let c = c2.sqrt();
        let pt = norm_cdf((tmu_a - tmu_b) / c);
        if mi >= warmup {
            acc[0].add(0.5, y);
            acc[1].add(pe, y);
            acc[2].add(pg, y);
            acc[3].add(pt, y);
        }
        // Updates.
        let d = prm.elo_k * (y - pe);
        for &i in &a {
            elo[i] += d;
        }
        for &i in &b {
            elo[i] -= d;
        }
        for &i in &a {
            period_games[i].push((mb, pb, y));
        }
        for &i in &b {
            period_games[i].push((ma, pa, 1.0 - y));
        }
        let (winners, losers, draw) = match m.winner {
            Outcome::A => (&a, &b, false),
            Outcome::B => (&b, &a, false),
            Outcome::Draw => (&a, &b, true),
        };
        let mu_w: f64 = winners.iter().map(|&i| ts[i].0).sum();
        let mu_l: f64 = losers.iter().map(|&i| ts[i].0).sum();
        let (v, w) = ts_vw((mu_w - mu_l) / c, prm.ts_draw_margin / c, draw);
        for (team, sign) in [(winners, 1.0), (losers, -1.0)] {
            for &i in team.iter() {
                let s2 = ts[i].1 * ts[i].1;
                ts[i].0 += sign * s2 / c * v;
                ts[i].1 = (s2 * (1.0 - s2 / c2 * w).max(1e-4)).sqrt();
            }
        }
    }
    flush(&mut gl, &mut period_games);
    let truth: Option<Vec<f64>> = (!h.true_skill.is_empty()).then(|| {
        names
            .iter()
            .map(|n| h.true_skill.get(*n).copied().unwrap_or(0.0))
            .collect()
    });
    let report = |name: &str, score: Vec<f64>, acc: &Acc| {
        let mut idx: Vec<usize> = (0..np).collect();
        idx.sort_by(|&x, &y| score[y].total_cmp(&score[x]).then(names[x].cmp(names[y])));
        let top = idx
            .iter()
            .take(top_n)
            .map(|&i| (names[i].to_string(), round(score[i], 1)))
            .collect();
        let rho = truth
            .as_ref()
            .filter(|_| name != "baseline")
            .map(|t| spearman(&score, t));
        acc.finish(name, top, rho)
    };
    Ok(vec![
        report("baseline", vec![0.0; np], &acc[0]),
        report("elo", elo.clone(), &acc[1]),
        report(
            "glicko2",
            gl.iter()
                .map(|p| 1500.0 + GLICKO_SCALE * (p.mu - 2.0 * p.phi))
                .collect(),
            &acc[2],
        ),
        report(
            "trueskill",
            ts.iter().map(|&(m, s)| m - 3.0 * s).collect(),
            &acc[3],
        ),
    ])
}

/// Synthetic history: hidden skills ~ N(0, 1); P(A wins) = logistic(skill diff * k).
pub fn synthetic(
    players: usize,
    team_size: usize,
    matches: usize,
    per_period: usize,
    draw: f64,
    seed: u64,
) -> Result<History> {
    if players < 2 * team_size || team_size == 0 {
        return Err(invalid("need at least 2 * team_size players"));
    }
    let mut rng = Rng::new(seed);
    let names: Vec<String> = (0..players).map(|i| format!("pilot{:03}", i + 1)).collect();
    let skill: Vec<f64> = (0..players).map(|_| rng.normal()).collect();
    let mut out = History::default();
    let mut idx: Vec<usize> = (0..players).collect();
    for k in 0..matches {
        // Partial shuffle picks 2*team_size distinct players.
        for i in 0..2 * team_size {
            let j = i + rng.below(players - i);
            idx.swap(i, j);
        }
        let (a, b) = (&idx[..team_size], &idx[team_size..2 * team_size]);
        let diff: f64 =
            a.iter().map(|&i| skill[i]).sum::<f64>() - b.iter().map(|&i| skill[i]).sum::<f64>();
        let p = crate::common::logistic(1.2 * diff / (team_size as f64).sqrt());
        let u = rng.next_f64();
        let winner = if (u - p).abs() < draw / 2.0 {
            Outcome::Draw
        } else if u < p {
            Outcome::A
        } else {
            Outcome::B
        };
        out.matches.push(MatchIn {
            a: a.iter().map(|&i| names[i].clone()).collect(),
            b: b.iter().map(|&i| names[i].clone()).collect(),
            winner,
            period: (k / per_period.max(1)) as u32,
        });
    }
    out.true_skill = names
        .iter()
        .cloned()
        .zip(skill.iter().map(|&s| round(s, 4)))
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_systems_beat_baseline_on_synthetic_data() {
        let h = synthetic(40, 3, 3000, 100, 0.0, 7).unwrap();
        let m = evaluate(&h, Params::default(), 300, 10, 5).unwrap();
        let base = m[0].log_loss;
        assert!((base - std::f64::consts::LN_2).abs() < 1e-3);
        for s in &m[1..] {
            assert!(s.log_loss < base, "{} {}", s.system, s.log_loss);
            assert!(
                s.skill_spearman.unwrap() > 0.6,
                "{} {:?}",
                s.system,
                s.skill_spearman
            );
        }
    }

    #[test]
    fn glicko_matches_glickman_example() {
        // Glickman's paper example: 1500/200 vs 1400/30 (W), 1550/100 (L), 1700/300 (L).
        let s = GLICKO_SCALE;
        let p = G2 {
            mu: 0.0,
            phi: 200.0 / s,
            sigma: 0.06,
        };
        let games = [
            (-100.0 / s, 30.0 / s, 1.0),
            (50.0 / s, 100.0 / s, 0.0),
            (200.0 / s, 300.0 / s, 0.0),
        ];
        let r = glicko_update(p, &games, 0.5);
        assert!((1500.0 + r.mu * s - 1464.06).abs() < 0.05);
        assert!((r.phi * s - 151.52).abs() < 0.05);
        assert!((r.sigma - 0.05999).abs() < 1e-4);
    }

    #[test]
    fn validation_finds_bad_rows() {
        let h = History {
            matches: vec![
                MatchIn {
                    a: vec!["x".into()],
                    b: vec!["x".into()],
                    winner: Outcome::A,
                    period: 2,
                },
                MatchIn {
                    a: vec!["y".into()],
                    b: vec![],
                    winner: Outcome::B,
                    period: 1,
                },
            ],
            true_skill: BTreeMap::new(),
        };
        assert_eq!(validate(&h).len(), 4);
    }
}
