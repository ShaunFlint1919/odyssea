//! `lvx-vox-raycast`: Amanatides–Woo voxel traversal for picking and line of sight.
//!
//! Rays are first clipped to the chunk box (slab test), then walk voxel boundaries with
//! per-axis `t_max`/`t_delta`. Air and water are not pickable. Correctness is checked
//! against an exact brute force (slab test of the ray against every pickable voxel, taking
//! the nearest entry). A block-edit simulation alternates breaking the picked block and
//! placing one against the hit face.

use serde::Serialize;

use crate::common::{block, Chunk, Rng};

#[inline]
pub const fn pickable(b: u8) -> bool {
    b != block::AIR && b != block::WATER
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Hit {
    pub voxel: [i64; 3],
    /// Outward normal of the face that was entered (zero if the ray starts inside).
    pub normal: [i8; 3],
    pub t: f64,
    pub block: u8,
}

/// Ray vs axis-aligned box `[lo, hi]`: (t_near, t_far, entry axis) or `None`.
#[inline]
fn slab(o: [f64; 3], inv: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> Option<(f64, f64, usize)> {
    let (mut tn, mut tf, mut axis) = (f64::NEG_INFINITY, f64::INFINITY, 3);
    for a in 0..3 {
        if inv[a].is_infinite() {
            if o[a] < lo[a] || o[a] > hi[a] {
                return None;
            }
            continue;
        }
        let t1 = (lo[a] - o[a]) * inv[a];
        let t2 = (hi[a] - o[a]) * inv[a];
        let (a1, a2) = if t1 < t2 { (t1, t2) } else { (t2, t1) };
        if a1 > tn {
            tn = a1;
            axis = a;
        }
        tf = tf.min(a2);
    }
    (tn <= tf).then_some((tn, tf, axis))
}

fn normal_for(axis: usize, dir: [f64; 3]) -> [i8; 3] {
    let mut n = [0i8; 3];
    if axis < 3 {
        n[axis] = if dir[axis] > 0.0 { -1 } else { 1 };
    }
    n
}

/// Reference DDA (bounds-checked voxel lookups). `dir` need not be normalized; `t` is in
/// units of `dir`.
pub fn raycast_reference(c: &Chunk, o: [f64; 3], dir: [f64; 3], max_t: f64) -> Option<Hit> {
    let inv = [1.0 / dir[0], 1.0 / dir[1], 1.0 / dir[2]];
    let hi = [c.sx as f64, c.sy as f64, c.sz as f64];
    let (tn, tf, axis) = slab(o, inv, [0.0; 3], hi)?;
    if tf < 0.0 {
        return None;
    }
    let mut t = tn.max(0.0);
    let mut normal = if tn > 0.0 {
        normal_for(axis, dir)
    } else {
        [0; 3]
    };
    let mut v = [0i64; 3];
    let (mut step, mut t_max, mut t_delta) = ([0i64; 3], [f64::INFINITY; 3], [f64::INFINITY; 3]);
    for a in 0..3 {
        let p = o[a] + dir[a] * t;
        let dim = hi[a] as i64;
        v[a] = (p.floor() as i64).clamp(0, dim - 1);
        if tn > 0.0 && a == axis {
            v[a] = if dir[a] > 0.0 { 0 } else { dim - 1 };
        }
        if dir[a] > 0.0 {
            step[a] = 1;
            t_max[a] = (v[a] as f64 + 1.0 - o[a]) * inv[a];
            t_delta[a] = inv[a];
        } else if dir[a] < 0.0 {
            step[a] = -1;
            t_max[a] = (v[a] as f64 - o[a]) * inv[a];
            t_delta[a] = -inv[a];
        }
    }
    loop {
        if t > max_t {
            return None;
        }
        let b = c.get(v[0], v[1], v[2]);
        if pickable(b) {
            return Some(Hit {
                voxel: v,
                normal,
                t,
                block: b,
            });
        }
        let a = if t_max[0] < t_max[1] {
            if t_max[0] < t_max[2] {
                0
            } else {
                2
            }
        } else if t_max[1] < t_max[2] {
            1
        } else {
            2
        };
        t = t_max[a];
        t_max[a] += t_delta[a];
        v[a] += step[a];
        normal = [0; 3];
        normal[a] = -step[a] as i8;
        if !c.in_bounds(v[0], v[1], v[2]) {
            return None;
        }
    }
}

const PICKABLE: [bool; 256] = {
    let mut t = [false; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = pickable(i as u8);
        i += 1;
    }
    t
};

/// Optimized DDA; bit-identical results to [`raycast_reference`] (same floating-point
/// operations in the same order). The walk keeps a linear voxel index and per-axis
/// "steps left before leaving the chunk" counters, so each step is one compare chain, one
/// add of a precomputed signed stride and one table lookup — no 3D bounds checks and no
/// index multiplication.
pub fn raycast(c: &Chunk, o: [f64; 3], dir: [f64; 3], max_t: f64) -> Option<Hit> {
    let inv = [1.0 / dir[0], 1.0 / dir[1], 1.0 / dir[2]];
    let hi = [c.sx as f64, c.sy as f64, c.sz as f64];
    let (tn, tf, axis) = slab(o, inv, [0.0; 3], hi)?;
    if tf < 0.0 {
        return None;
    }
    let mut t = tn.max(0.0);
    let dims = [c.sx as i64, c.sy as i64, c.sz as i64];
    let strides = [1isize, (c.sx * c.sz) as isize, c.sx as isize];
    let mut v = [0i64; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    let mut left = [i64::MAX; 3];
    let mut dstride = [0isize; 3];
    let mut nrm = [0i8; 3];
    for a in 0..3 {
        let p = o[a] + dir[a] * t;
        v[a] = (p.floor() as i64).clamp(0, dims[a] - 1);
        if tn > 0.0 && a == axis {
            v[a] = if dir[a] > 0.0 { 0 } else { dims[a] - 1 };
        }
        if dir[a] > 0.0 {
            t_max[a] = (v[a] as f64 + 1.0 - o[a]) * inv[a];
            t_delta[a] = inv[a];
            left[a] = dims[a] - 1 - v[a];
            dstride[a] = strides[a];
            nrm[a] = -1;
        } else if dir[a] < 0.0 {
            t_max[a] = (v[a] as f64 - o[a]) * inv[a];
            t_delta[a] = -inv[a];
            left[a] = v[a];
            dstride[a] = -strides[a];
            nrm[a] = 1;
        }
    }
    let mut idx = (v[0] + dims[0] * (v[2] + dims[2] * v[1])) as isize;
    let mut last = if tn > 0.0 { axis } else { 3 };
    let blocks = &c.blocks[..];
    loop {
        if t > max_t {
            return None;
        }
        let b = blocks[idx as usize];
        if PICKABLE[b as usize] {
            let mut normal = [0i8; 3];
            if last < 3 {
                normal[last] = nrm[last];
            }
            let u = idx as usize;
            let voxel = [
                (u % c.sx) as i64,
                (u / (c.sx * c.sz)) as i64,
                ((u / c.sx) % c.sz) as i64,
            ];
            return Some(Hit {
                voxel,
                normal,
                t,
                block: b,
            });
        }
        // Same tie-breaking as the reference, computed without branches.
        let c01 = t_max[0] < t_max[1];
        let c02 = t_max[0] < t_max[2];
        let c12 = t_max[1] < t_max[2];
        let a = 2 - 2 * (c01 & c02) as usize - (!c01 & c12) as usize;
        if left[a] == 0 {
            return None;
        }
        left[a] -= 1;
        t = t_max[a];
        t_max[a] += t_delta[a];
        idx += dstride[a];
        last = a;
    }
}

/// Exact brute force: nearest entry over all pickable voxels.
pub fn raycast_brute(c: &Chunk, o: [f64; 3], dir: [f64; 3], max_t: f64) -> Option<Hit> {
    let inv = [1.0 / dir[0], 1.0 / dir[1], 1.0 / dir[2]];
    let mut best: Option<Hit> = None;
    for y in 0..c.sy {
        for z in 0..c.sz {
            for x in 0..c.sx {
                let b = c.blocks[c.idx(x, y, z)];
                if !pickable(b) {
                    continue;
                }
                let lo = [x as f64, y as f64, z as f64];
                let Some((tn, tf, axis)) =
                    slab(o, inv, lo, [lo[0] + 1.0, lo[1] + 1.0, lo[2] + 1.0])
                else {
                    continue;
                };
                if tf < 0.0 {
                    continue;
                }
                let t = tn.max(0.0);
                if t > max_t || best.is_some_and(|h| h.t <= t) {
                    continue;
                }
                let normal = if tn > 0.0 {
                    normal_for(axis, dir)
                } else {
                    [0; 3]
                };
                best = Some(Hit {
                    voxel: [x as i64, y as i64, z as i64],
                    normal,
                    t,
                    block: b,
                });
            }
        }
    }
    best
}

/// Do two hits agree (allowing ties where the ray grazes an edge or corner)?
pub fn same_hit(a: Option<Hit>, b: Option<Hit>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.voxel == y.voxel || (x.t - y.t).abs() < 1e-9,
        _ => false,
    }
}

/// Is the segment `a → b` free of pickable blocks (endpoint voxels excluded)?
pub fn line_of_sight(c: &Chunk, a: [f64; 3], b: [f64; 3]) -> bool {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let end = [
        b[0].floor() as i64,
        b[1].floor() as i64,
        b[2].floor() as i64,
    ];
    let start = [
        a[0].floor() as i64,
        a[1].floor() as i64,
        a[2].floor() as i64,
    ];
    match raycast(c, a, d, 1.0) {
        None => true,
        Some(h) => h.voxel == end || h.voxel == start,
    }
}

/// Random direction (rejection sampling in the unit ball).
pub fn random_dir(r: &mut Rng) -> [f64; 3] {
    loop {
        let v = [
            r.range_f64(-1.0, 1.0),
            r.range_f64(-1.0, 1.0),
            r.range_f64(-1.0, 1.0),
        ];
        let l2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
        if l2 > 1e-6 && l2 <= 1.0 {
            let l = l2.sqrt();
            return [v[0] / l, v[1] / l, v[2] / l];
        }
    }
}

/// Random origin within the chunk box, extended by `margin` on every side.
pub fn random_origin(r: &mut Rng, c: &Chunk, margin: f64) -> [f64; 3] {
    [
        r.range_f64(-margin, c.sx as f64 + margin),
        r.range_f64(-margin, c.sy as f64 + margin),
        r.range_f64(-margin, c.sz as f64 + margin),
    ]
}

#[derive(Debug, Default, Serialize)]
pub struct EditSim {
    pub picks: usize,
    pub misses: usize,
    pub broken: usize,
    pub placed: usize,
    pub blocked_places: usize,
    pub checksum: u64,
}

/// Picking simulation: cameras above the terrain look down-ish; odd picks break the hit
/// block, even picks place stone against the hit face if that cell is free.
pub fn simulate_edits(c: &mut Chunk, r: &mut Rng, n: usize, reach: f64) -> EditSim {
    let mut s = EditSim::default();
    for k in 0..n {
        let o = [
            r.range_f64(0.0, c.sx as f64),
            r.range_f64(c.sy as f64 * 0.6, c.sy as f64),
            r.range_f64(0.0, c.sz as f64),
        ];
        let mut d = random_dir(r);
        d[1] = -d[1].abs() - 0.2;
        s.picks += 1;
        let Some(h) = raycast(c, o, d, reach) else {
            s.misses += 1;
            continue;
        };
        if k % 2 == 1 {
            c.set(
                h.voxel[0] as usize,
                h.voxel[1] as usize,
                h.voxel[2] as usize,
                block::AIR,
            );
            s.broken += 1;
        } else {
            let p = [
                h.voxel[0] + h.normal[0] as i64,
                h.voxel[1] + h.normal[1] as i64,
                h.voxel[2] + h.normal[2] as i64,
            ];
            if h.normal != [0; 3]
                && c.in_bounds(p[0], p[1], p[2])
                && !pickable(c.get(p[0], p[1], p[2]))
            {
                c.set(p[0] as usize, p[1] as usize, p[2] as usize, block::STONE);
                s.placed += 1;
            } else {
                s.blocked_places += 1;
            }
        }
    }
    s.checksum = crate::common::fnv1a(&c.blocks);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_ray_hits_expected_face() {
        let mut c = Chunk::new(8, 8, 8);
        c.set(5, 2, 3, block::STONE);
        let h = raycast(&c, [0.5, 2.5, 3.5], [1.0, 0.0, 0.0], 100.0).unwrap();
        assert_eq!(h.voxel, [5, 2, 3]);
        assert_eq!(h.normal, [-1, 0, 0]);
        assert!((h.t - 4.5).abs() < 1e-12);
        // From outside the chunk.
        let h = raycast(&c, [-3.0, 2.5, 3.5], [1.0, 0.0, 0.0], 100.0).unwrap();
        assert!((h.t - 8.0).abs() < 1e-12);
        assert!(raycast(&c, [0.5, 2.5, 3.5], [1.0, 0.0, 0.0], 3.0).is_none());
        assert!(line_of_sight(&c, [0.5, 5.5, 0.5], [7.5, 5.5, 7.5]));
        assert!(!line_of_sight(&c, [0.5, 2.5, 3.5], [7.5, 2.5, 3.5]));
    }

    #[test]
    fn dda_matches_brute_force() {
        let c = crate::vox_gen::generate(
            &crate::vox_gen::GenParams {
                seed: 5,
                size: 16,
                height: 32,
                sea_level: 12,
                ..Default::default()
            },
            0,
            0,
        );
        let mut r = Rng::new(2);
        for _ in 0..2000 {
            let o = random_origin(&mut r, &c, 4.0);
            let d = random_dir(&mut r);
            let a = raycast(&c, o, d, 64.0);
            let b = raycast_brute(&c, o, d, 64.0);
            assert!(same_hit(a, b), "o {o:?} d {d:?}: {a:?} vs {b:?}");
            if let (Some(x), Some(y)) = (a, b) {
                assert_eq!(x.normal, y.normal);
            }
            assert_eq!(a, raycast_reference(&c, o, d, 64.0));
        }
    }
}
