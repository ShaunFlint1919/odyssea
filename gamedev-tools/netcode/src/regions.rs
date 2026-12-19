//! Server region planner: player populations by location and candidate
//! regions → estimated RTTs (great-circle distance × route inflation over
//! fiber + fixed overhead), coverage within a latency target, greedy best-k
//! selection, and an exact optimum check when the search space is small.

use crate::common::{NetError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlayerGroup {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub count: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Region {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    /// Relative monthly cost (for reporting only).
    #[serde(default = "one")]
    pub cost: f64,
}

fn one() -> f64 {
    1.0
}
fn default_route() -> f64 {
    1.6
}
fn default_overhead() -> f64 {
    12.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Plan {
    pub players: Vec<PlayerGroup>,
    pub regions: Vec<Region>,
    pub target_rtt_ms: f64,
    pub k: usize,
    pub min_coverage: f64,
    /// Path length inflation over the great circle.
    #[serde(default = "default_route")]
    pub route_factor: f64,
    /// Last-mile + processing overhead added to every RTT (ms).
    #[serde(default = "default_overhead")]
    pub overhead_ms: f64,
}

pub const EARTH_RADIUS_KM: f64 = 6371.0;
/// Light in fiber: ~200 km per ms.
pub const FIBER_KM_PER_MS: f64 = 200.0;

pub fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_KM * a.sqrt().min(1.0).asin()
}

impl Plan {
    pub fn validate(&self) -> Result<()> {
        if self.players.is_empty() || self.regions.is_empty() || self.k == 0 {
            return Err(NetError::Invalid("need players, regions and k >= 1".into()));
        }
        for p in &self.players {
            if !(-90.0..=90.0).contains(&p.lat)
                || !(-180.0..=180.0).contains(&p.lon)
                || p.count < 0.0
            {
                return Err(NetError::Invalid(format!(
                    "player group {} out of range",
                    p.name
                )));
            }
        }
        for r in &self.regions {
            if !(-90.0..=90.0).contains(&r.lat) || !(-180.0..=180.0).contains(&r.lon) {
                return Err(NetError::Invalid(format!("region {} out of range", r.id)));
            }
        }
        Ok(())
    }

    pub fn rtt(&self, p: &PlayerGroup, r: &Region) -> f64 {
        let km = haversine_km(p.lat, p.lon, r.lat, r.lon) * self.route_factor;
        2.0 * km / FIBER_KM_PER_MS + self.overhead_ms
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Assignment {
    pub group: String,
    pub region: String,
    pub rtt_ms: f64,
    pub within_target: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanReport {
    pub selected: Vec<String>,
    pub coverage: f64,
    pub weighted_avg_rtt_ms: f64,
    pub optimal_coverage: Option<f64>,
    pub greedy_gap: Option<f64>,
    pub assignments: Vec<Assignment>,
    pub greedy_steps: Vec<(String, f64)>,
    pub pass: bool,
}

/// (coverage fraction, weighted mean RTT) for a set of region indices.
fn score(rtt: &[Vec<f64>], counts: &[f64], set: &[usize], target: f64) -> (f64, f64) {
    let total: f64 = counts.iter().sum::<f64>().max(1e-12);
    let (mut cov, mut sum) = (0.0, 0.0);
    for (g, row) in rtt.iter().enumerate() {
        let best = set.iter().map(|&r| row[r]).fold(f64::INFINITY, f64::min);
        if best <= target {
            cov += counts[g];
        }
        sum += best * counts[g];
    }
    (cov / total, sum / total)
}

fn better(a: (f64, f64), b: (f64, f64)) -> bool {
    a.0 > b.0 + 1e-12 || ((a.0 - b.0).abs() <= 1e-12 && a.1 < b.1)
}

fn combos(n: usize, k: usize) -> f64 {
    (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
}

pub fn plan(p: &Plan) -> Result<PlanReport> {
    p.validate()?;
    let k = p.k.min(p.regions.len());
    let rtt: Vec<Vec<f64>> = p
        .players
        .iter()
        .map(|g| p.regions.iter().map(|r| p.rtt(g, r)).collect())
        .collect();
    let counts: Vec<f64> = p.players.iter().map(|g| g.count).collect();
    let mut set: Vec<usize> = Vec::with_capacity(k);
    let mut steps = Vec::new();
    for _ in 0..k {
        let mut best: Option<(usize, (f64, f64))> = None;
        for r in 0..p.regions.len() {
            if set.contains(&r) {
                continue;
            }
            set.push(r);
            let s = score(&rtt, &counts, &set, p.target_rtt_ms);
            set.pop();
            if best.is_none_or(|(_, b)| better(s, b)) {
                best = Some((r, s));
            }
        }
        if let Some((r, s)) = best {
            set.push(r);
            steps.push((p.regions[r].id.clone(), s.0));
        }
    }
    let (coverage, avg) = score(&rtt, &counts, &set, p.target_rtt_ms);
    // exact search when the number of subsets is small
    let optimal = if combos(p.regions.len(), k) <= 50_000.0 {
        let mut idx: Vec<usize> = (0..k).collect();
        let n = p.regions.len();
        let mut best = 0.0f64;
        // Coverage only needs "some region in the set is within target" per
        // group, so precompute that as one bitset per region and OR the k
        // bitsets per subset. Covered counts are summed in group order, as in
        // `score`, so the fraction is bit-identical.
        let total: f64 = counts.iter().sum::<f64>().max(1e-12);
        let words = counts.len().div_ceil(64);
        let mut within = vec![0u64; n * words];
        for (g, row) in rtt.iter().enumerate() {
            for (r, &t) in row.iter().enumerate() {
                if t <= p.target_rtt_ms {
                    within[r * words + g / 64] |= 1 << (g % 64);
                }
            }
        }
        let mut cover = vec![0u64; words];
        loop {
            cover.fill(0);
            for &r in &idx {
                for (c, w) in cover.iter_mut().zip(&within[r * words..(r + 1) * words]) {
                    *c |= w;
                }
            }
            let mut cov = 0.0;
            for (wi, &w) in cover.iter().enumerate() {
                let mut bits = w;
                while bits != 0 {
                    let g = wi * 64 + bits.trailing_zeros() as usize;
                    cov += counts[g];
                    bits &= bits - 1;
                }
            }
            best = best.max(cov / total);
            // next combination
            let mut i = k;
            while i > 0 && idx[i - 1] == n - k + i - 1 {
                i -= 1;
            }
            if i == 0 {
                break;
            }
            idx[i - 1] += 1;
            for j in i..k {
                idx[j] = idx[j - 1] + 1;
            }
        }
        Some(best)
    } else {
        None
    };
    let assignments = p
        .players
        .iter()
        .enumerate()
        .map(|(g, grp)| {
            let (r, t) = set
                .iter()
                .map(|&r| (r, rtt[g][r]))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap_or((0, f64::INFINITY));
            Assignment {
                group: grp.name.clone(),
                region: p.regions[r].id.clone(),
                rtt_ms: t,
                within_target: t <= p.target_rtt_ms,
            }
        })
        .collect();
    Ok(PlanReport {
        selected: set.iter().map(|&r| p.regions[r].id.clone()).collect(),
        coverage,
        weighted_avg_rtt_ms: avg,
        greedy_gap: optimal.map(|o| o - coverage),
        optimal_coverage: optimal,
        assignments,
        greedy_steps: steps,
        pass: coverage + 1e-12 >= p.min_coverage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_k(k: usize) -> Plan {
        let g = |name: &str, lat, lon, count| PlayerGroup {
            name: name.into(),
            lat,
            lon,
            count,
        };
        let r = |id: &str, lat, lon| Region {
            id: id.into(),
            lat,
            lon,
            cost: 1.0,
        };
        Plan {
            players: vec![
                g("nyc", 40.7, -74.0, 100.0),
                g("paris", 48.9, 2.35, 80.0),
                g("tokyo", 35.7, 139.7, 60.0),
            ],
            regions: vec![
                r("us-east", 39.0, -77.5),
                r("eu-west", 53.3, -6.3),
                r("ap-ne", 35.6, 139.8),
            ],
            target_rtt_ms: 60.0,
            k,
            min_coverage: 0.95,
            route_factor: 1.6,
            overhead_ms: 12.0,
        }
    }

    #[test]
    fn haversine_known_distance() {
        // London to Paris ≈ 344 km
        let d = haversine_km(51.5074, -0.1278, 48.8566, 2.3522);
        assert!((d - 344.0).abs() < 5.0, "{d}");
    }

    #[test]
    fn greedy_picks_biggest_population_first() {
        let r = plan(&plan_k(1)).unwrap();
        assert_eq!(r.selected, vec!["us-east".to_string()]);
        assert!(!r.pass);
        let r3 = plan(&plan_k(3)).unwrap();
        assert!((r3.coverage - 1.0).abs() < 1e-9);
        assert!(r3.pass);
        assert_eq!(r3.greedy_gap, Some(0.0));
    }
}
