//! Player sharding planner: consistent hashing with virtual nodes, jump hash,
//! weighted rendezvous, modulo and range sharding compared on balance, data
//! movement when shards are added/removed, and hotspots under skewed traffic.

use crate::common::{fnv1a, invalid, mix64, Result};
use crate::rng::{Rng, Zipf};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShardSpec {
    pub name: String,
    #[serde(default = "one")]
    pub capacity: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Ring,
    Jump,
    Rendezvous,
    Modulo,
    Range,
}

pub const ALL: [Strategy; 5] = [
    Strategy::Ring,
    Strategy::Jump,
    Strategy::Rendezvous,
    Strategy::Modulo,
    Strategy::Range,
];

#[inline]
pub fn key_hash(key: u64) -> u64 {
    mix64(key ^ 0x5eed_5eed_5eed_5eed)
}

/// A built placement function over a fixed shard list.
pub enum Placement {
    /// Sorted ring points with a radix index on the top 16 hash bits.
    Ring(Ring),
    Jump(u32),
    /// Per-shard seeds grouped by capacity (see [`Rendezvous`]).
    Rendezvous(Rendezvous),
    Modulo(u64),
    /// Upper bounds (exclusive) of key ranges per shard.
    Range(Vec<u64>),
}

const RADIX_BITS: u32 = 16;

/// Consistent-hash ring stored as parallel arrays (hashes, owners) plus a
/// 2^16-entry radix table: `index[b]` is the first point whose top 16 bits are
/// >= b, so a lookup only binary-searches the handful of points in one bucket.
pub struct Ring {
    hashes: Vec<u64>,
    owners: Vec<u32>,
    index: Vec<u32>,
}

impl Ring {
    fn new(mut pts: Vec<(u64, u32)>) -> Ring {
        pts.sort_unstable();
        let hashes: Vec<u64> = pts.iter().map(|p| p.0).collect();
        let owners: Vec<u32> = pts.iter().map(|p| p.1).collect();
        let buckets = 1usize << RADIX_BITS;
        let mut index = Vec::with_capacity(buckets + 1);
        let mut i = 0usize;
        for b in 0..buckets as u64 {
            while i < hashes.len() && (hashes[i] >> (64 - RADIX_BITS)) < b {
                i += 1;
            }
            index.push(i as u32);
        }
        index.push(hashes.len() as u32);
        Ring {
            hashes,
            owners,
            index,
        }
    }

    #[inline]
    fn locate_hash(&self, h: u64) -> usize {
        let b = (h >> (64 - RADIX_BITS)) as usize;
        let (lo, hi) = (self.index[b] as usize, self.index[b + 1] as usize);
        let i = lo + self.hashes[lo..hi].partition_point(|&x| x < h);
        self.owners[if i == self.hashes.len() { 0 } else { i }] as usize
    }
}

/// Weighted rendezvous hashing (score = -capacity / ln(u)). Shards are grouped
/// by capacity: inside a group the score is monotone in `u`, so only the
/// group's best `u` needs a logarithm — one `ln` per key when capacities are
/// uniform instead of one per shard.
pub struct Rendezvous {
    /// (capacity, [(shard index, seed)]) in first-appearance order.
    groups: Vec<(f64, Vec<(usize, u64)>)>,
}

impl Rendezvous {
    fn new(shards: &[ShardSpec]) -> Rendezvous {
        let mut groups: Vec<(f64, Vec<(usize, u64)>)> = Vec::new();
        for (i, s) in shards.iter().enumerate() {
            let seed = fnv1a(s.name.as_bytes());
            match groups.iter_mut().find(|g| g.0 == s.capacity) {
                Some(g) => g.1.push((i, seed)),
                None => groups.push((s.capacity, vec![(i, seed)])),
            }
        }
        Rendezvous { groups }
    }

    #[inline]
    fn locate_hash(&self, h: u64) -> usize {
        let mut best = (f64::MIN, usize::MAX);
        for (cap, members) in &self.groups {
            let (mut bu, mut bi) = (0u64, usize::MAX);
            for &(i, seed) in members {
                let u = mix64(h ^ seed) >> 11;
                if bi == usize::MAX || u > bu {
                    (bu, bi) = (u, i);
                }
            }
            let u = (bu as f64 + 0.5) / (1u64 << 53) as f64;
            let score = -cap / u.ln();
            if score > best.0 || (score == best.0 && bi < best.1) {
                best = (score, bi);
            }
        }
        best.1
    }
}

/// Jump consistent hash (Lamping & Veach).
pub fn jump(mut key: u64, buckets: u32) -> u32 {
    let (mut b, mut j) = (-1i64, 0i64);
    while j < i64::from(buckets) {
        b = j;
        key = key.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(1);
        j = ((b + 1) as f64 * ((1u64 << 31) as f64 / ((key >> 33) + 1) as f64)) as i64;
    }
    b as u32
}

impl Placement {
    pub fn build(
        strategy: Strategy,
        shards: &[ShardSpec],
        vnodes: u32,
        key_space: u64,
    ) -> Placement {
        match strategy {
            Strategy::Ring => {
                let mut pts = Vec::new();
                for (i, s) in shards.iter().enumerate() {
                    let n = ((f64::from(vnodes) * s.capacity).round() as u32).max(1);
                    for v in 0..n {
                        pts.push((mix64(fnv1a(format!("{}#{v}", s.name).as_bytes())), i as u32));
                    }
                }
                Placement::Ring(Ring::new(pts))
            }
            Strategy::Jump => Placement::Jump(shards.len() as u32),
            Strategy::Rendezvous => Placement::Rendezvous(Rendezvous::new(shards)),
            Strategy::Modulo => Placement::Modulo(shards.len() as u64),
            Strategy::Range => {
                let total: f64 = shards.iter().map(|s| s.capacity).sum();
                let mut acc = 0.0;
                let mut bounds: Vec<u64> = shards
                    .iter()
                    .map(|s| {
                        acc += s.capacity;
                        (key_space as f64 * acc / total).round() as u64
                    })
                    .collect();
                if let Some(l) = bounds.last_mut() {
                    *l = u64::MAX;
                }
                Placement::Range(bounds)
            }
        }
    }

    /// Shard index for a player id.
    pub fn locate(&self, key: u64) -> usize {
        match self {
            Placement::Ring(r) => r.locate_hash(key_hash(key)),
            Placement::Jump(n) => jump(key_hash(key), *n) as usize,
            Placement::Rendezvous(r) => r.locate_hash(key_hash(key)),
            Placement::Modulo(n) => (key_hash(key) % n) as usize,
            Placement::Range(bounds) => bounds.partition_point(|&b| b <= key),
        }
    }
}

/// Synthetic player population: sequential ids, activity weight = Zipf "whale"
/// factor × recency (newer players are more active).
pub fn population(keys: u64, skew: f64, seed: u64) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let z = Zipf::new(keys as usize, skew);
    let mut perm: Vec<usize> = (0..keys as usize).collect();
    rng.shuffle(&mut perm);
    (0..keys as usize)
        .map(|id| z.weight(perm[id]) * keys as f64 * (0.25 + 1.5 * id as f64 / keys as f64))
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyReport {
    pub strategy: Strategy,
    /// max over shards of (key share / capacity share).
    pub key_imbalance: f64,
    /// Traffic imbalance excluding hot keys.
    pub traffic_imbalance: f64,
    pub hot_shards: Vec<String>,
    /// Whale keys above 1% of an average shard's traffic (isolate or cache them).
    pub hot_keys: usize,
    pub add_moved: f64,
    pub add_ideal: f64,
    pub remove_moved: f64,
    pub remove_ideal: f64,
    pub notes: Vec<String>,
}

fn assign(p: &Placement, keys: u64) -> Vec<u32> {
    (0..keys).map(|k| p.locate(k) as u32).collect()
}

/// Assign every key under several placements, one scoped thread each.
fn assign_all(ps: &[&Placement], keys: u64) -> Vec<Vec<u32>> {
    std::thread::scope(|sc| {
        let handles: Vec<_> = ps
            .iter()
            .map(|p| sc.spawn(move || assign(p, keys)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("assign thread"))
            .collect()
    })
}

/// max over shards of (share of load) / (share of capacity); 1.0 is perfect.
fn imbalance(load: &[f64], shards: &[ShardSpec]) -> f64 {
    let total: f64 = load.iter().sum();
    let cap: f64 = shards.iter().map(|s| s.capacity).sum();
    if total <= 0.0 {
        return 0.0;
    }
    load.iter()
        .zip(shards)
        .map(|(l, s)| (l / total) / (s.capacity / cap))
        .fold(0.0, f64::max)
}

/// Analyse one strategy: balance, hotspots and movement on +1 / -1 shard.
pub fn analyze(
    strategy: Strategy,
    shards: &[ShardSpec],
    vnodes: u32,
    weights: &[f64],
    hot_factor: f64,
) -> Result<StrategyReport> {
    if shards.len() < 2 {
        return Err(invalid("need at least 2 shards"));
    }
    let keys = weights.len() as u64;
    // Base, +1 shard and -1 shard placements are independent: assign them in parallel.
    let p = Placement::build(strategy, shards, vnodes, keys);
    let mut grown = shards.to_vec();
    grown.push(ShardSpec {
        name: format!(
            "{}-new",
            shards[0].name.split('-').next().unwrap_or("shard")
        ),
        capacity: shards.iter().map(|s| s.capacity).sum::<f64>() / shards.len() as f64,
    });
    // Remove the middle shard by name (jump can only drop the last bucket).
    let victim = if strategy == Strategy::Jump {
        shards.len() - 1
    } else {
        shards.len() / 2
    };
    let shrunk: Vec<ShardSpec> = shards
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != victim)
        .map(|(_, s)| s.clone())
        .collect();
    let pg = Placement::build(strategy, &grown, vnodes, keys);
    let ps = Placement::build(strategy, &shrunk, vnodes, keys);
    let mut owners = assign_all(&[&p, &pg, &ps], keys);
    let (shrunk_owner, grown_owner, owner) = (
        owners.pop().expect("3"),
        owners.pop().expect("3"),
        owners.pop().expect("3"),
    );
    // Hot keys (whales above 1% of an average shard's traffic) are reported for
    // isolation and excluded from the placement-driven hotspot check.
    let total: f64 = weights.iter().sum();
    let hot_key_cut = 0.01 * total / shards.len() as f64;
    let mut kload = vec![0f64; shards.len()];
    let mut tload = vec![0f64; shards.len()];
    let mut hot_keys = 0usize;
    for (k, &s) in owner.iter().enumerate() {
        kload[s as usize] += 1.0;
        if weights[k] > hot_key_cut {
            hot_keys += 1;
        } else {
            tload[s as usize] += weights[k];
        }
    }
    let tmean = tload
        .iter()
        .zip(shards)
        .map(|(l, s)| l / s.capacity)
        .sum::<f64>()
        / shards.len() as f64;
    let hot_shards = shards
        .iter()
        .zip(&tload)
        .filter(|(s, l)| *l / s.capacity > hot_factor * tmean)
        .map(|(s, _)| s.name.clone())
        .collect();

    let mut notes = vec![];
    let uniform = shards
        .iter()
        .all(|s| (s.capacity - shards[0].capacity).abs() < 1e-9);
    if matches!(strategy, Strategy::Jump | Strategy::Modulo) && !uniform {
        notes.push("ignores shard capacities".to_string());
    }
    if strategy == Strategy::Jump {
        notes.push("can only remove the last bucket".to_string());
    }
    let moved_add = owner
        .iter()
        .zip(&grown_owner)
        .filter(|(a, b)| a != b)
        .count() as f64
        / keys as f64;
    let add_ideal =
        grown.last().map_or(0.0, |s| s.capacity) / grown.iter().map(|s| s.capacity).sum::<f64>();
    let map_back: Vec<u32> = (0..shards.len() as u32)
        .filter(|&i| i as usize != victim)
        .collect();
    let moved_rm = owner
        .iter()
        .zip(&shrunk_owner)
        .filter(|(a, b)| map_back[**b as usize] != **a)
        .count() as f64
        / keys as f64;
    let remove_ideal = kload[victim] / keys as f64;
    Ok(StrategyReport {
        strategy,
        key_imbalance: imbalance(&kload, shards),
        traffic_imbalance: imbalance(&tload, shards),
        hot_shards,
        hot_keys,
        add_moved: moved_add,
        add_ideal,
        remove_moved: moved_rm,
        remove_ideal,
        notes,
    })
}

pub fn uniform_shards(n: usize) -> Vec<ShardSpec> {
    (0..n)
        .map(|i| ShardSpec {
            name: format!("shard-{i:02}"),
            capacity: 1.0,
        })
        .collect()
}

/// Lookup throughput workload: checksum of placements for `n` keys.
pub fn lookup_checksum(p: &Placement, n: u64) -> u64 {
    let mut h = 0u64;
    for k in 0..n {
        h = h
            .wrapping_mul(31)
            .wrapping_add(p.locate(k.wrapping_mul(0x9e37_79b9)) as u64);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consistent_strategies_move_little() {
        let shards = uniform_shards(10);
        let w = population(50_000, 1.0, 3);
        for s in [Strategy::Ring, Strategy::Jump, Strategy::Rendezvous] {
            let r = analyze(s, &shards, 200, &w, 1.5).unwrap();
            assert!(r.add_moved < 2.0 * r.add_ideal, "{s:?} {}", r.add_moved);
            assert!(
                r.remove_moved < 1.5 * r.remove_ideal + 0.01,
                "{s:?} {}",
                r.remove_moved
            );
            assert!(r.key_imbalance < 1.3, "{s:?} {}", r.key_imbalance);
        }
        let m = analyze(Strategy::Modulo, &shards, 200, &w, 1.5).unwrap();
        assert!(m.add_moved > 0.8);
    }

    #[test]
    fn range_sharding_has_recency_hotspot() {
        let shards = uniform_shards(8);
        let w = population(40_000, 0.6, 3);
        let r = analyze(Strategy::Range, &shards, 100, &w, 1.3).unwrap();
        assert!(r.hot_shards.contains(&"shard-07".to_string()), "{r:?}");
        assert!((r.key_imbalance - 1.0).abs() < 0.01);
    }

    #[test]
    fn grouped_rendezvous_and_radix_ring_match_naive_lookup() {
        let mut shards = uniform_shards(12);
        for (i, s) in shards.iter_mut().enumerate() {
            s.capacity = [1.0, 2.0, 0.5][i % 3];
        }
        let naive_hrw = |key: u64| {
            let h = key_hash(key);
            let mut best = (f64::MIN, 0usize);
            for (i, s) in shards.iter().enumerate() {
                let u = ((mix64(h ^ fnv1a(s.name.as_bytes())) >> 11) as f64 + 0.5)
                    / (1u64 << 53) as f64;
                let score = -s.capacity / u.ln();
                if score > best.0 {
                    best = (score, i);
                }
            }
            best.1
        };
        let mut pts: Vec<(u64, u32)> = vec![];
        for (i, s) in shards.iter().enumerate() {
            for v in 0..((50.0 * s.capacity) as u32).max(1) {
                pts.push((mix64(fnv1a(format!("{}#{v}", s.name).as_bytes())), i as u32));
            }
        }
        pts.sort_unstable();
        let naive_ring = |key: u64| {
            let h = key_hash(key);
            let i = pts.partition_point(|p| p.0 < h);
            pts[if i == pts.len() { 0 } else { i }].1 as usize
        };
        let hrw = Placement::build(Strategy::Rendezvous, &shards, 50, 0);
        let ring = Placement::build(Strategy::Ring, &shards, 50, 0);
        for k in 0..200_000u64 {
            assert_eq!(hrw.locate(k), naive_hrw(k), "hrw key {k}");
            assert_eq!(ring.locate(k), naive_ring(k), "ring key {k}");
        }
    }

    #[test]
    fn weighted_rendezvous_follows_capacity() {
        let mut shards = uniform_shards(4);
        shards[0].capacity = 3.0;
        let w = vec![1.0; 60_000];
        let r = analyze(Strategy::Rendezvous, &shards, 100, &w, 1.5).unwrap();
        assert!(r.key_imbalance < 1.1, "{}", r.key_imbalance);
        assert_eq!(jump(12345, 1), 0);
    }
}
