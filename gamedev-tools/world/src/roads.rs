//! River and road network generation on a heightmap.
//! Rivers: priority-flood depression filling, D8 flow directions, flow accumulation.
//! Roads: settlements placed on flat, watered land; MST links routed by A* with a
//! slope-weighted cost, river-crossing (bridge) penalty and reuse of existing roads.

use crate::common::{Grid, Rng, N8};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Map an f64 to a u64 whose unsigned order equals `f64::total_cmp` order.
#[inline]
fn total_key(v: f64) -> u64 {
    let b = v.to_bits();
    if b >> 63 == 1 {
        !b
    } else {
        b | (1 << 63)
    }
}

/// Inverse of [`total_key`].
#[inline]
fn from_total_key(k: u64) -> f64 {
    f64::from_bits(if k >> 63 == 1 { k & !(1 << 63) } else { !k })
}

/// Euclidean step length for each `N8` offset (1 for orthogonal, sqrt 2 for diagonal).
const N8_RUN: [f64; 8] = {
    let mut r = [1.0f64; 8];
    let mut k = 0;
    while k < 8 {
        if N8[k].0 != 0 && N8[k].1 != 0 {
            r[k] = std::f64::consts::SQRT_2;
        }
        k += 1;
    }
    r
};

/// Packed heap key: `f64::total_cmp` order on `z`, then index (the order of the former
/// `(total-ordered f64, usize)` tuple keys), compared as a single integer.
#[inline]
fn heap_key(z: f64, i: usize) -> u128 {
    ((total_key(z) as u128) << 64) | i as u128
}

/// Priority-flood: raise pits so every land cell drains to the border or the sea.
pub fn fill_depressions(h: &Grid<f64>, sea: f64) -> Grid<f64> {
    let mut out = h.clone();
    let mut done = vec![false; h.data.len()];
    let mut init = Vec::new();
    for y in 0..h.h {
        for x in 0..h.w {
            let i = h.idx(x, y);
            if x == 0 || y == 0 || x + 1 == h.w || y + 1 == h.h || h.data[i] < sea {
                done[i] = true;
                init.push(Reverse(heap_key(h.data[i], i)));
            }
        }
    }
    let mut pq = BinaryHeap::from(init);
    const EPS: f64 = 1e-7;
    let (w, hh) = (h.w as i64, h.h as i64);
    while let Some(Reverse(key)) = pq.pop() {
        let i = key as u64 as usize;
        let z = out.data[i];
        let (x, y) = ((i % h.w) as i64, (i / h.w) as i64);
        for (ox, oy) in N8 {
            let (nx, ny) = (x + ox, y + oy);
            if nx < 0 || ny < 0 || nx >= w || ny >= hh {
                continue;
            }
            let j = (ny * w + nx) as usize;
            if !done[j] {
                done[j] = true;
                out.data[j] = out.data[j].max(z + EPS);
                pq.push(Reverse(heap_key(out.data[j], j)));
            }
        }
    }
    out
}

/// D8 flow accumulation (each cell contributes 1 unit of rain). Returns accumulation per cell.
pub fn flow_accumulation(filled: &Grid<f64>) -> Vec<f64> {
    let n = filled.data.len();
    let (w, h) = (filled.w as i64, filled.h as i64);
    // D8 receiver of every cell (steepest strictly positive drop, first in N8 order).
    let mut recv = vec![usize::MAX; n];
    for (i, r) in recv.iter_mut().enumerate() {
        let (x, y) = ((i % filled.w) as i64, (i / filled.w) as i64);
        let zi = filled.data[i];
        let mut best_drop = 0.0;
        for (d, (ox, oy)) in N8.into_iter().enumerate() {
            let (nx, ny) = (x + ox, y + oy);
            if nx < 0 || ny < 0 || nx >= w || ny >= h {
                continue;
            }
            let j = (ny * w + nx) as usize;
            let drop = (zi - filled.data[j]) / N8_RUN[d];
            if drop > best_drop {
                best_drop = drop;
                *r = j;
            }
        }
    }
    // Receivers are strictly lower, so the graph is a forest. Accumulating in any
    // topological order (donors before receivers) matches the former highest-first sweep
    // exactly: every value is a whole number of cells, so f64 addition is exact and the
    // summation order cannot change a bit.
    let mut indeg = vec![0u32; n];
    for &j in &recv {
        if j != usize::MAX {
            indeg[j] += 1;
        }
    }
    let mut acc = vec![1.0f64; n];
    let mut stack: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    while let Some(i) = stack.pop() {
        let j = recv[i];
        if j != usize::MAX {
            acc[j] += acc[i];
            indeg[j] -= 1;
            if indeg[j] == 0 {
                stack.push(j);
            }
        }
    }
    acc
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settlement {
    pub name: String,
    pub x: usize,
    pub y: usize,
}

/// Mask of the largest 8-connected land mass (cells at or above `sea`).
pub fn largest_landmass(h: &Grid<f64>, sea: f64) -> Vec<bool> {
    let n = h.data.len();
    let mut comp = vec![usize::MAX; n];
    let mut sizes = Vec::new();
    let mut stack = Vec::new();
    for s in 0..n {
        if comp[s] != usize::MAX || h.data[s] < sea {
            continue;
        }
        let id = sizes.len();
        let mut size = 0;
        comp[s] = id;
        stack.push(s);
        while let Some(i) = stack.pop() {
            size += 1;
            let (x, y) = ((i % h.w) as i64, (i / h.w) as i64);
            for (ox, oy) in N8 {
                let (nx, ny) = (x + ox, y + oy);
                if h.in_bounds(nx, ny) {
                    let j = h.idx(nx as usize, ny as usize);
                    if comp[j] == usize::MAX && h.data[j] >= sea {
                        comp[j] = id;
                        stack.push(j);
                    }
                }
            }
        }
        sizes.push(size);
    }
    let best = (0..sizes.len()).max_by_key(|&i| (sizes[i], usize::MAX - i));
    comp.iter().map(|&c| Some(c) == best).collect()
}

/// Score cells of the largest land mass (flat, near rivers, mid elevation) and place
/// `count` settlements greedily with a minimum spacing.
pub fn place_settlements(
    h: &Grid<f64>,
    river: &[bool],
    sea: f64,
    count: usize,
    spacing: f64,
    seed: u64,
) -> Vec<Settlement> {
    let mut rng = Rng::new(seed ^ 0x5E77);
    let mut scored: Vec<(f64, usize)> = Vec::new();
    let land = largest_landmass(h, sea);
    let r = 3i64;
    for y in 2..h.h.saturating_sub(2) {
        for x in 2..h.w.saturating_sub(2) {
            let i = h.idx(x, y);
            let z = h.data[i];
            if z < sea + 0.01 || river[i] || !land[i] {
                continue;
            }
            let mut rough = 0.0;
            let mut near_river = false;
            let ru = r as usize;
            if x >= ru && y >= ru && x + ru < h.w && y + ru < h.h {
                // Interior: same cells in the same (row-major) order, without bounds checks.
                for ny in y - ru..=y + ru {
                    let row = ny * h.w;
                    let span = row + x - ru..=row + x + ru;
                    for (&hj, &rj) in h.data[span.clone()].iter().zip(&river[span]) {
                        rough += (hj - z).abs();
                        near_river |= rj;
                    }
                }
            } else {
                for dy in -r..=r {
                    for dx in -r..=r {
                        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                        if h.in_bounds(nx, ny) {
                            let j = h.idx(nx as usize, ny as usize);
                            rough += (h.data[j] - z).abs();
                            near_river |= river[j];
                        }
                    }
                }
            }
            let score = -rough * 50.0 + if near_river { 1.0 } else { 0.0 }
                - (z - (sea + 0.15)).abs() * 2.0
                + rng.f64() * 0.05;
            scored.push((score, i));
        }
    }
    // Visit candidates best score first, ties by index (a total order, so popping a heap
    // yields exactly the order of the former full sort, but only as far as needed).
    let mut scored: BinaryHeap<(u64, Reverse<usize>)> = scored
        .into_iter()
        .map(|(sc, i)| (total_key(sc), Reverse(i)))
        .collect();
    let mut out: Vec<Settlement> = Vec::new();
    while let Some((_, Reverse(i))) = scored.pop() {
        if out.len() >= count {
            break;
        }
        let (x, y) = (i % h.w, i / h.w);
        let far = out.iter().all(|s| {
            let (dx, dy) = (s.x as f64 - x as f64, s.y as f64 - y as f64);
            (dx * dx + dy * dy).sqrt() >= spacing
        });
        if far {
            out.push(Settlement {
                name: format!("town_{}", out.len()),
                x,
                y,
            });
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct RoadCost {
    /// World height units per normalised height unit (cell = 1 unit).
    pub vertical_scale: f64,
    pub max_slope_deg: f64,
    pub slope_weight: f64,
    pub bridge_cost: f64,
    /// Cost multiplier for walking on an existing road.
    pub reuse_factor: f64,
    pub sea: f64,
}

/// Reusable A* search buffers.
pub struct Pathfinder {
    g: Vec<f64>,
    from: Vec<usize>,
    stamp: Vec<u32>,
    cur: u32,
    heap: BinaryHeap<Reverse<u128>>,
}

impl Pathfinder {
    pub fn new(n: usize) -> Self {
        Pathfinder {
            g: vec![0.0; n],
            from: vec![0; n],
            stamp: vec![0; n],
            cur: 0,
            heap: BinaryHeap::new(),
        }
    }

    /// A* from `a` to `b`. Returns the cell path and its cost.
    pub fn find(
        &mut self,
        h: &Grid<f64>,
        river: &[bool],
        road: &[bool],
        c: &RoadCost,
        a: usize,
        b: usize,
    ) -> Option<(Vec<usize>, f64)> {
        self.cur += 1;
        self.heap.clear();
        let (bx, by) = ((b % h.w) as f64, (b / h.w) as f64);
        let heur = |i: usize| {
            let (x, y) = ((i % h.w) as f64, (i / h.w) as f64);
            ((x - bx).powi(2) + (y - by).powi(2)).sqrt() * c.reuse_factor.min(1.0)
        };
        self.g[a] = 0.0;
        self.stamp[a] = self.cur;
        self.from[a] = a;
        self.heap.push(Reverse(heap_key(heur(a), a)));
        let max_grad = c.max_slope_deg.to_radians().tan();
        while let Some(Reverse(key)) = self.heap.pop() {
            let i = key as u64 as usize;
            let f = from_total_key((key >> 64) as u64);
            if i == b {
                let mut path = vec![b];
                let mut k = b;
                while k != a {
                    k = self.from[k];
                    path.push(k);
                }
                path.reverse();
                return Some((path, self.g[b]));
            }
            if f > self.g[i] + heur(i) + 1e-9 {
                continue;
            }
            let (x, y) = ((i % h.w) as i64, (i / h.w) as i64);
            let gi = self.g[i];
            for (k, (ox, oy)) in N8.into_iter().enumerate() {
                let (nx, ny) = (x + ox, y + oy);
                if nx < 0 || ny < 0 || nx >= h.w as i64 || ny >= h.h as i64 {
                    continue;
                }
                let j = ny as usize * h.w + nx as usize;
                if h.data[j] < c.sea {
                    continue;
                }
                // No diagonal squeezing between two river cells: crossings must bridge.
                if ox != 0
                    && oy != 0
                    && river[h.idx((x + ox) as usize, y as usize)]
                    && river[h.idx(x as usize, (y + oy) as usize)]
                {
                    continue;
                }
                let run = N8_RUN[k];
                let grad = (h.data[j] - h.data[i]).abs() * c.vertical_scale / run;
                if grad > max_grad {
                    continue;
                }
                let mut step = run * (1.0 + c.slope_weight * grad * grad);
                if river[j] && !road[j] {
                    step += c.bridge_cost;
                }
                if road[j] {
                    step *= c.reuse_factor;
                }
                let ng = gi + step;
                if self.stamp[j] != self.cur || ng < self.g[j] {
                    self.stamp[j] = self.cur;
                    self.g[j] = ng;
                    self.from[j] = i;
                    self.heap.push(Reverse(heap_key(ng + heur(j), j)));
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RoadLink {
    pub from: String,
    pub to: String,
    pub length_cells: usize,
    pub cost: f64,
    pub path: Vec<[usize; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Network {
    pub settlements: Vec<Settlement>,
    pub roads: Vec<RoadLink>,
    pub unreachable: Vec<(String, String)>,
    pub river_cells: usize,
    pub bridges: usize,
    #[serde(skip)]
    pub river: Vec<bool>,
    #[serde(skip)]
    pub road: Vec<bool>,
}

/// Link settlements by an MST (Prim on straight-line distance), routing each edge with A*.
pub fn build_network(
    h: &Grid<f64>,
    river: Vec<bool>,
    settlements: Vec<Settlement>,
    c: &RoadCost,
) -> Network {
    let n = settlements.len();
    let mut road = vec![false; h.data.len()];
    let mut pf = Pathfinder::new(h.data.len());
    let mut in_tree = vec![false; n];
    let mut roads = Vec::new();
    let mut unreachable = Vec::new();
    if n > 0 {
        in_tree[0] = true;
    }
    let d2 = |a: &Settlement, b: &Settlement| {
        let (dx, dy) = (a.x as f64 - b.x as f64, a.y as f64 - b.y as f64);
        dx * dx + dy * dy
    };
    for _ in 1..n {
        let mut best: Option<(f64, usize, usize)> = None;
        for i in (0..n).filter(|&i| in_tree[i]) {
            for j in (0..n).filter(|&j| !in_tree[j]) {
                let d = d2(&settlements[i], &settlements[j]);
                if best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, i, j));
                }
            }
        }
        let Some((_, i, j)) = best else { break };
        in_tree[j] = true;
        let (sa, sb) = (&settlements[i], &settlements[j]);
        match pf.find(h, &river, &road, c, h.idx(sa.x, sa.y), h.idx(sb.x, sb.y)) {
            Some((path, cost)) => {
                for &k in &path {
                    road[k] = true;
                }
                roads.push(RoadLink {
                    from: sa.name.clone(),
                    to: sb.name.clone(),
                    length_cells: path.len(),
                    cost: (cost * 100.0).round() / 100.0,
                    path: path.iter().map(|&k| [k % h.w, k / h.w]).collect(),
                });
            }
            None => unreachable.push((sa.name.clone(), sb.name.clone())),
        }
    }
    let river_cells = river.iter().filter(|&&r| r).count();
    let bridges = river.iter().zip(&road).filter(|(&r, &d)| r && d).count();
    Network {
        settlements,
        roads,
        unreachable,
        river_cells,
        bridges,
        river,
        road,
    }
}

/// River mask: land cells whose flow accumulation reaches `threshold`.
pub fn river_mask(h: &Grid<f64>, sea: f64, threshold: f64) -> Vec<bool> {
    let filled = fill_depressions(h, sea);
    let acc = flow_accumulation(&filled);
    h.data
        .iter()
        .zip(&acc)
        .map(|(&z, &a)| z >= sea && a >= threshold)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_converges_in_valley() {
        // V-shaped valley draining toward y = 0.
        let mut h = Grid::new(11, 11, 0.0);
        for y in 0..11 {
            for x in 0..11 {
                h.set(x, y, 0.5 + (x as f64 - 5.0).abs() * 0.03 + y as f64 * 0.01);
            }
        }
        let acc = flow_accumulation(&fill_depressions(&h, 0.0));
        let valley = acc[h.idx(5, 1)];
        assert!(valley > 20.0, "valley accumulation {valley}");
        assert!(acc[h.idx(0, 5)] <= 2.0);
    }

    #[test]
    fn landmass_picks_biggest_island() {
        let mut h = Grid::new(10, 3, 0.0);
        for x in [0usize, 4, 5, 6] {
            h.set(x, 1, 1.0);
        }
        let m = largest_landmass(&h, 0.5);
        assert!(m[h.idx(5, 1)] && !m[h.idx(0, 1)]);
    }

    #[test]
    fn fill_removes_pits() {
        let mut h = Grid::new(5, 5, 0.6);
        h.set(2, 2, 0.1);
        let f = fill_depressions(&h, 0.0);
        assert!(*f.get(2, 2) >= 0.6);
    }

    #[test]
    fn astar_avoids_cliff_and_detects_unreachable() {
        let mut h = Grid::new(10, 10, 0.5);
        for y in 0..9 {
            h.set(5, y, 1.0); // wall with a gap at y = 9
        }
        let c = RoadCost {
            vertical_scale: 100.0,
            max_slope_deg: 30.0,
            slope_weight: 1.0,
            bridge_cost: 5.0,
            reuse_factor: 0.5,
            sea: 0.0,
        };
        let river = vec![false; 100];
        let road = vec![false; 100];
        let mut pf = Pathfinder::new(100);
        let (path, _) = pf
            .find(&h, &river, &road, &c, h.idx(1, 1), h.idx(8, 1))
            .unwrap();
        assert!(path.iter().any(|&k| k / 10 == 9), "path must use the gap");
        h.set(5, 9, 1.0);
        assert!(pf
            .find(&h, &river, &road, &c, h.idx(1, 1), h.idx(8, 1))
            .is_none());
    }
}
