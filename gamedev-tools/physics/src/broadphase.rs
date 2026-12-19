//! Broadphase algorithms over 3D AABBs: brute force, sweep-and-prune (sorted
//! on X) and a uniform hash grid. All three must report identical pair sets.

use crate::common::{PhysError, Result, Rng, Vec3};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn overlaps(&self, o: &Aabb) -> bool {
        self.min.x <= o.max.x
            && o.min.x <= self.max.x
            && self.min.y <= o.max.y
            && o.min.y <= self.max.y
            && self.min.z <= o.max.z
            && o.min.z <= self.max.z
    }
}

#[derive(Debug, Deserialize)]
pub struct SceneBox {
    #[serde(default)]
    pub name: Option<String>,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Debug, Deserialize)]
pub struct Scene {
    pub aabbs: Vec<SceneBox>,
}

/// Converts scene boxes, rejecting inverted or non-finite boxes.
pub fn scene_to_aabbs(scene: &Scene) -> Result<Vec<Aabb>> {
    let mut out = Vec::with_capacity(scene.aabbs.len());
    for (i, b) in scene.aabbs.iter().enumerate() {
        let name = b.name.clone().unwrap_or_else(|| format!("#{i}"));
        if b.min.iter().chain(b.max.iter()).any(|v| !v.is_finite()) {
            return Err(PhysError::Invalid(format!("box {name}: non-finite bound")));
        }
        if (0..3).any(|a| b.min[a] > b.max[a]) {
            return Err(PhysError::Invalid(format!("box {name}: min > max")));
        }
        out.push(Aabb {
            min: Vec3::new(b.min[0], b.min[1], b.min[2]),
            max: Vec3::new(b.max[0], b.max[1], b.max[2]),
        });
    }
    Ok(out)
}

/// Generates `n` random boxes in a cube of side `world` with sizes in `[smin, smax]`.
pub fn generate(n: usize, world: f64, smin: f64, smax: f64, seed: u64) -> Vec<Aabb> {
    let mut rng = Rng::new(seed);
    (0..n)
        .map(|_| {
            let c = Vec3::new(
                rng.range(0.0, world),
                rng.range(0.0, world),
                rng.range(0.0, world),
            );
            let h = Vec3::new(
                rng.range(smin, smax),
                rng.range(smin, smax),
                rng.range(smin, smax),
            ) * 0.5;
            Aabb {
                min: c - h,
                max: c + h,
            }
        })
        .collect()
}

/// Structure-of-arrays copy of a box set, so the hot pair loops stream over
/// contiguous coordinates instead of striding through `Aabb` structs.
#[derive(Default)]
struct Soa {
    min: [Vec<f64>; 3],
    max: [Vec<f64>; 3],
}

impl Soa {
    fn fill<I: Iterator<Item = Aabb>>(&mut self, it: I, cap: usize) {
        for a in 0..3 {
            self.min[a].clear();
            self.max[a].clear();
            self.min[a].reserve(cap);
            self.max[a].reserve(cap);
        }
        for b in it {
            for a in 0..3 {
                self.min[a].push(b.min.get(a));
                self.max[a].push(b.max.get(a));
            }
        }
    }
}

pub fn brute_force(boxes: &[Aabb], out: &mut Vec<(u32, u32)>) {
    out.clear();
    let mut s = Soa::default();
    s.fill(boxes.iter().copied(), boxes.len());
    for i in 0..boxes.len() {
        pairs_in_range(&s, i, i + 1, boxes.len(), |j| {
            out.push((i as u32, j as u32))
        });
    }
}

/// Tests box `k` against boxes `lo..hi` of `s` (all six interval checks,
/// branch-free) and calls `hit` with each overlapping index, in order.
#[inline(always)]
fn pairs_in_range<F: FnMut(usize)>(s: &Soa, k: usize, lo: usize, hi: usize, mut hit: F) {
    let (ax0, ay0, az0) = (s.min[0][k], s.min[1][k], s.min[2][k]);
    let (ax1, ay1, az1) = (s.max[0][k], s.max[1][k], s.max[2][k]);
    let nx = &s.min[0][lo..hi];
    let ny = &s.min[1][lo..hi];
    let nz = &s.min[2][lo..hi];
    let xx = &s.max[0][lo..hi];
    let xy = &s.max[1][lo..hi];
    let xz = &s.max[2][lo..hi];
    let len = nx.len();
    let (ny, nz, xx, xy, xz) = (&ny[..len], &nz[..len], &xx[..len], &xy[..len], &xz[..len]);
    let test = |m: usize| {
        (ax0 <= xx[m])
            & (nx[m] <= ax1)
            & (ay0 <= xy[m])
            & (ny[m] <= ay1)
            & (az0 <= xz[m])
            & (nz[m] <= az1)
    };
    // Blocks of 8 build a hit mask without branches (vectorizable); hits are
    // rare, so the per-bit loop almost never runs.
    const W: usize = 8;
    let blocks = len / W;
    for blk in 0..blocks {
        let base = blk * W;
        let mut mask = 0u32;
        for t in 0..W {
            mask |= (test(base + t) as u32) << t;
        }
        while mask != 0 {
            let t = mask.trailing_zeros() as usize;
            hit(lo + base + t);
            mask &= mask - 1;
        }
    }
    for m in blocks * W..len {
        if test(m) {
            hit(lo + m);
        }
    }
}

/// Sweep and prune along X. `order` is scratch storage reused between calls.
pub fn sweep_and_prune(boxes: &[Aabb], order: &mut Vec<u32>, out: &mut Vec<(u32, u32)>) {
    out.clear();
    order.clear();
    order.extend(0..boxes.len() as u32);
    order.sort_unstable_by(|&a, &b| boxes[a as usize].min.x.total_cmp(&boxes[b as usize].min.x));
    // Coordinates in sweep order, so the inner loop reads memory sequentially.
    let mut s = Soa::default();
    s.fill(order.iter().map(|&i| boxes[i as usize]), boxes.len());
    let n = order.len();
    for k in 0..n {
        // sorted by min.x: candidates are the run of boxes starting at or
        // before this box's max.x
        let ax1 = s.max[0][k];
        let end = k + 1 + s.min[0][k + 1..].partition_point(|&x| x <= ax1);
        let a = order[k];
        pairs_in_range(&s, k, k + 1, end, |m| {
            let b = order[m];
            out.push((a.min(b), a.max(b)));
        });
    }
    out.sort_unstable();
}

fn cell_of(v: f64, cell: f64) -> i32 {
    (v / cell).floor() as i32
}

/// Uniform grid. A pair is reported only from the cell containing the max
/// of both mins, so no dedup set is needed. Cell membership is built as a
/// sorted (cell, box) list instead of a hash map of vectors: same pairs, no
/// per-cell allocations.
pub fn uniform_grid(boxes: &[Aabb], cell: f64, out: &mut Vec<(u32, u32)>) {
    out.clear();
    let mut entries: Vec<((i32, i32, i32), u32)> = Vec::with_capacity(boxes.len() * 2);
    for (i, b) in boxes.iter().enumerate() {
        for x in cell_of(b.min.x, cell)..=cell_of(b.max.x, cell) {
            for y in cell_of(b.min.y, cell)..=cell_of(b.max.y, cell) {
                for z in cell_of(b.min.z, cell)..=cell_of(b.max.z, cell) {
                    entries.push(((x, y, z), i as u32));
                }
            }
        }
    }
    // (cell, box) order: boxes within a cell stay in index order.
    entries.sort_unstable();
    // box coordinates in entry order, so each cell's boxes are contiguous
    let mut soa = Soa::default();
    soa.fill(entries.iter().map(|e| boxes[e.1 as usize]), entries.len());
    let mut start = 0;
    while start < entries.len() {
        let key = entries[start].0;
        let mut end = start + 1;
        while end < entries.len() && entries[end].0 == key {
            end += 1;
        }
        let (cx, cy, cz) = key;
        for k in start..end {
            let a = entries[k].1;
            pairs_in_range(&soa, k, k + 1, end, |m| {
                let b = entries[m].1;
                let mx = soa.min[0][k].max(soa.min[0][m]);
                let my = soa.min[1][k].max(soa.min[1][m]);
                let mz = soa.min[2][k].max(soa.min[2][m]);
                if cell_of(mx, cell) == cx && cell_of(my, cell) == cy && cell_of(mz, cell) == cz {
                    out.push((a.min(b), a.max(b)));
                }
            });
        }
        start = end;
    }
    out.sort_unstable();
}

/// Suggested grid cell size: twice the mean box extent.
pub fn auto_cell(boxes: &[Aabb]) -> f64 {
    if boxes.is_empty() {
        return 1.0;
    }
    let sum: f64 = boxes
        .iter()
        .map(|b| {
            let e = b.max - b.min;
            (e.x + e.y + e.z) / 3.0
        })
        .sum();
    (2.0 * sum / boxes.len() as f64).max(1e-6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_algorithms_agree_on_random_boxes() {
        let boxes = generate(400, 50.0, 0.5, 4.0, 42);
        let (mut a, mut b, mut c, mut s) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        brute_force(&boxes, &mut a);
        sweep_and_prune(&boxes, &mut s, &mut b);
        uniform_grid(&boxes, auto_cell(&boxes), &mut c);
        assert!(!a.is_empty());
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn touching_boxes_count_and_inverted_rejected() {
        let s: Scene = serde_json::from_str(
            r#"{"aabbs":[{"min":[0,0,0],"max":[1,1,1]},{"min":[1,0,0],"max":[2,1,1]}]}"#,
        )
        .unwrap();
        let boxes = scene_to_aabbs(&s).unwrap();
        let mut out = Vec::new();
        uniform_grid(&boxes, 0.7, &mut out);
        assert_eq!(out, vec![(0, 1)]);
        let bad: Scene =
            serde_json::from_str(r#"{"aabbs":[{"min":[0,2,0],"max":[1,1,1]}]}"#).unwrap();
        assert!(scene_to_aabbs(&bad).is_err());
    }
}
