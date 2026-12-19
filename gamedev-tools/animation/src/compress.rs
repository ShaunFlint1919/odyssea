//! Error-bounded keyframe reduction: per-channel Ramer–Douglas–Peucker on
//! (frame, value) curves with hierarchy-aware tolerances, followed by
//! uniform quantization. The result is verified in world space with FK and
//! tolerances are tightened until the world-space bound holds.

use crate::bvh::{Channel, Clip, FkCache, Joint};
use crate::common::{AnimError, Quat, Result, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub joint: usize,
    pub channel: Channel,
    pub min: f64,
    pub max: f64,
    pub bits: u32,
    /// Key frame indices (always includes first and last frame).
    pub keys: Vec<u32>,
    /// Quantized values, one per key.
    pub values: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressedClip {
    pub name: String,
    pub frame_time: f64,
    pub frame_count: usize,
    pub joints: Vec<Joint>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Copy)]
pub struct CompressOptions {
    /// Max allowed world-space joint position error (skeleton units).
    pub max_error: f64,
    pub bits: u32,
    pub max_bits: u32,
    pub max_iterations: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompressStats {
    pub original_bytes: usize,
    pub compressed_bytes: usize,
    pub ratio: f64,
    pub total_samples: usize,
    pub kept_keys: usize,
    pub bits: u32,
    pub iterations: usize,
    pub max_world_error: f64,
    pub mean_world_error: f64,
    pub worst_joint: String,
    pub worst_frame: usize,
    pub within_bound: bool,
}

/// Indices kept by RDP on a 1-D series using vertical (value) error.
/// `stack` and `out` are reused scratch buffers.
pub fn rdp_keys(values: &[f64], tol: f64, stack: &mut Vec<(usize, usize)>, out: &mut Vec<usize>) {
    let tree = HullTree::for_series(values);
    rdp_with(values, tol, tree.as_ref(), stack, out);
}

/// [`rdp_keys`] with a prebuilt (or absent) hull tree for `values`.
fn rdp_with(
    values: &[f64],
    tol: f64,
    tree: Option<&HullTree>,
    stack: &mut Vec<(usize, usize)>,
    out: &mut Vec<usize>,
) {
    out.clear();
    stack.clear();
    let n = values.len();
    if n == 0 {
        return;
    }
    out.push(0);
    if n == 1 {
        return;
    }
    out.push(n - 1);
    stack.push((0, n - 1));
    let mut heap = std::collections::BinaryHeap::new();
    while let Some((a, b)) = stack.pop() {
        let worst = match tree {
            Some(t) if b - a > HULL_LEAF => t.farthest(values, a, b, &mut heap),
            _ => farthest_scan(values, a, b, a + 1, b, (0.0, 0)),
        };
        if worst.0 > tol {
            out.push(worst.1);
            stack.push((a, worst.1));
            stack.push((worst.1, b));
        }
    }
    // Keys are distinct (each split lies strictly inside its segment), so
    // a presence map yields the same ascending list as sorting.
    if out.len() * 8 > n {
        let mut seen = vec![false; n];
        for &k in out.iter() {
            seen[k] = true;
        }
        out.clear();
        out.extend((0..n).filter(|&i| seen[i]));
    } else {
        out.sort_unstable();
    }
}

/// Vertical distance of sample `i` from the chord (a, b), exactly as RDP
/// measures it.
#[inline]
fn chord_error(values: &[f64], a: usize, b: usize, i: usize) -> f64 {
    let (va, vb) = (values[a], values[b]);
    let t = (i - a) as f64 / (b - a) as f64;
    (values[i] - (va + (vb - va) * t)).abs()
}

/// Linear scan of samples `lo..hi` against chord (a, b), continuing from
/// `worst`: the first strictly larger error wins.
fn farthest_scan(
    values: &[f64],
    a: usize,
    b: usize,
    lo: usize,
    hi: usize,
    mut worst: (f64, usize),
) -> (f64, usize) {
    for i in lo..hi {
        let e = chord_error(values, a, b, i);
        if e > worst.0 {
            worst = (e, i);
        }
    }
    worst
}

const HULL_LEAF: usize = 32;

/// Segment tree over sample indices whose nodes hold the upper and lower
/// convex hulls of their points `(i, v[i])`. The chord error is affine in
/// `(i, v)`, so its maximum over a node is attained at a hull vertex; that
/// gives a tight upper bound per node for branch and bound.
struct HullTree {
    /// Per node: (start, upper len, lower len) into `idx`.
    nodes: Vec<(u32, u32, u32)>,
    idx: Vec<u32>,
    leaves: usize,
    n: usize,
    /// Slack added to every bound: 1e-7 of the value magnitude, orders of
    /// magnitude above the rounding error of the chord / hull arithmetic.
    margin: f64,
}

impl HullTree {
    /// A tree for long all-finite series (short ones are scanned directly;
    /// non-finite values would break the bounds).
    fn for_series(v: &[f64]) -> Option<Self> {
        (v.len() >= 2 * HULL_LEAF && v.iter().all(|x| x.is_finite())).then(|| HullTree::new(v))
    }

    fn new(v: &[f64]) -> Self {
        let n = v.len();
        let leaves = n.div_ceil(HULL_LEAF).next_power_of_two();
        let mut nodes = vec![(0u32, 0u32, 0u32); 2 * leaves];
        let mut idx: Vec<u32> = Vec::with_capacity(4 * n);
        let mag = v.iter().fold(0.0f64, |m, x| m.max(x.abs()));
        let cross = |o: u32, a: u32, b: u32| {
            let (ox, oy) = (o as f64, v[o as usize]);
            (a as f64 - ox) * (v[b as usize] - oy) - (v[a as usize] - oy) * (b as f64 - ox)
        };
        // Monotone chain over points sorted by index: upper hull of `up`
        // followed by lower hull of `low`, appended to `idx`.
        let hulls = |up: &[u32], low: &[u32], idx: &mut Vec<u32>| -> (u32, u32) {
            let start = idx.len();
            for &p in up {
                while idx.len() >= start + 2
                    && cross(idx[idx.len() - 2], idx[idx.len() - 1], p) >= 0.0
                {
                    idx.pop();
                }
                idx.push(p);
            }
            let lstart = idx.len();
            for &p in low {
                while idx.len() >= lstart + 2
                    && cross(idx[idx.len() - 2], idx[idx.len() - 1], p) <= 0.0
                {
                    idx.pop();
                }
                idx.push(p);
            }
            ((lstart - start) as u32, (idx.len() - lstart) as u32)
        };
        for leaf in 0..leaves {
            let lo = (leaf * HULL_LEAF).min(n);
            let hi = ((leaf + 1) * HULL_LEAF).min(n);
            let pts: Vec<u32> = (lo as u32..hi as u32).collect();
            let start = idx.len() as u32;
            let (u, l) = hulls(&pts, &pts, &mut idx);
            nodes[leaves + leaf] = (start, u, l);
        }
        // The upper (lower) hull of a union is made of vertices of the
        // children's upper (lower) hulls; left indices precede right ones.
        let (mut up, mut low) = (Vec::new(), Vec::new());
        for k in (1..leaves).rev() {
            up.clear();
            low.clear();
            for c in [nodes[2 * k], nodes[2 * k + 1]] {
                let s = c.0 as usize;
                up.extend_from_slice(&idx[s..s + c.1 as usize]);
                low.extend_from_slice(&idx[s + c.1 as usize..s + (c.1 + c.2) as usize]);
            }
            let start = idx.len() as u32;
            let (u, l) = hulls(&up, &low, &mut idx);
            nodes[k] = (start, u, l);
        }
        HullTree {
            nodes,
            idx,
            leaves,
            n,
            margin: 1e-7 * (mag + 1.0),
        }
    }

    /// Index range `[lo, hi)` covered by node `k`.
    fn span(&self, k: usize) -> (usize, usize) {
        let depth = usize::BITS - 1 - k.leading_zeros();
        let width = (self.leaves >> depth) * HULL_LEAF;
        let first = (k - (1 << depth)) * width;
        (first.min(self.n), (first + width).min(self.n))
    }

    /// Upper bound (with margin) on the computed chord error of any point
    /// of node `k`.
    fn bound(&self, v: &[f64], a: usize, b: usize, k: usize) -> f64 {
        let (start, up, low) = self.nodes[k];
        let (va, vb) = (v[a], v[b]);
        let line = |i: usize| va + (vb - va) * ((i as f64 - a as f64) / (b - a) as f64);
        let s = start as usize;
        let mut ub = f64::NEG_INFINITY;
        for &i in &self.idx[s..s + up as usize] {
            ub = ub.max(v[i as usize] - line(i as usize));
        }
        for &i in &self.idx[s + up as usize..s + (up + low) as usize] {
            ub = ub.max(line(i as usize) - v[i as usize]);
        }
        ub + self.margin
    }

    /// Same result as `farthest_scan(v, a, b, a + 1, b, (0.0, 0))`: the
    /// largest chord error, at its first index (`(0.0, 0)` if none is > 0).
    fn farthest(
        &self,
        v: &[f64],
        a: usize,
        b: usize,
        heap: &mut std::collections::BinaryHeap<(OrdF64, usize)>,
    ) -> (f64, usize) {
        let (lo, hi) = (a + 1, b);
        // `best.1 == usize::MAX`: nothing above zero yet.
        let mut best = (0.0f64, usize::MAX);
        heap.clear();
        heap.push((OrdF64(self.bound(v, a, b, 1)), 1));
        while let Some((OrdF64(ub), k)) = heap.pop() {
            if ub < best.0 {
                break; // every remaining node is bounded lower still
            }
            let (s, e) = self.span(k);
            if ub == best.0 && s > best.1 {
                continue; // can only tie, and later than the current best
            }
            if k >= self.leaves {
                for i in s.max(lo)..e.min(hi) {
                    let err = chord_error(v, a, b, i);
                    if err > best.0 || (err == best.0 && best.1 != usize::MAX && i < best.1) {
                        best = (err, i);
                    }
                }
                continue;
            }
            for c in [2 * k, 2 * k + 1] {
                let (cs, ce) = self.span(c);
                if cs < hi && ce > lo && cs < ce {
                    heap.push((OrdF64(self.bound(v, a, b, c)), c));
                }
            }
        }
        if best.1 == usize::MAX {
            (0.0, 0)
        } else {
            best
        }
    }
}

/// Total order wrapper for heap keys (bounds are finite).
#[derive(Clone, Copy, PartialEq)]
struct OrdF64(f64);
impl Eq for OrdF64 {}
impl PartialOrd for OrdF64 {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for OrdF64 {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// Longest path (sum of child offsets) below each joint: a rotation error
/// of d radians at joint j moves descendants by at most d * reach[j].
pub fn joint_reach(joints: &[Joint]) -> Vec<f64> {
    let mut reach: Vec<f64> = joints
        .iter()
        .map(|j| j.end_site.map(|e| e.length()).unwrap_or(0.0))
        .collect();
    for i in (1..joints.len()).rev() {
        if let Some(p) = joints[i].parent {
            reach[p] = reach[p].max(reach[i] + joints[i].offset.length());
        }
    }
    reach
}

fn quantize(v: f64, min: f64, max: f64, bits: u32) -> u32 {
    let levels = ((1u64 << bits) - 1) as f64;
    if max - min < 1e-12 {
        return 0;
    }
    (((v - min) / (max - min)) * levels)
        .round()
        .clamp(0.0, levels) as u32
}

fn dequantize(q: u32, min: f64, max: f64, bits: u32) -> f64 {
    let levels = ((1u64 << bits) - 1) as f64;
    min + (max - min) * (q as f64 / levels)
}

/// One channel's samples with the per-clip data every encode pass reuses.
struct Series {
    values: Vec<f64>,
    min: f64,
    max: f64,
    tree: Option<HullTree>,
}

fn channel_series(clip: &Clip) -> Vec<Series> {
    let mut out = Vec::with_capacity(clip.channel_count());
    let mut c = 0;
    for j in &clip.joints {
        for _ in &j.channels {
            let values: Vec<f64> = clip.frames.iter().map(|frame| frame[c]).collect();
            let (min, max) = values
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| {
                    (a.min(v), b.max(v))
                });
            let tree = HullTree::for_series(&values);
            out.push(Series {
                values,
                min,
                max,
                tree,
            });
            c += 1;
        }
    }
    out
}

fn encode(
    clip: &Clip,
    series: &[Series],
    scale: f64,
    bits: u32,
    reach: &[f64],
    max_error: f64,
) -> CompressedClip {
    let mut tracks = Vec::new();
    let (mut stack, mut keys) = (Vec::new(), Vec::new());
    let mut c = 0;
    for (ji, j) in clip.joints.iter().enumerate() {
        for ch in &j.channels {
            let sr = &series[c];
            let tol = if ch.is_rotation() {
                (max_error / reach[ji].max(1e-3)).to_degrees() * scale
            } else {
                max_error * scale
            };
            let (min, max) = (sr.min, sr.max);
            rdp_with(&sr.values, tol, sr.tree.as_ref(), &mut stack, &mut keys);
            if max - min < 1e-9 {
                keys.truncate(1);
            }
            tracks.push(Track {
                joint: ji,
                channel: *ch,
                min,
                max,
                bits,
                keys: keys.iter().map(|&k| k as u32).collect(),
                values: keys
                    .iter()
                    .map(|&k| quantize(sr.values[k], min, max, bits))
                    .collect(),
            });
            c += 1;
        }
    }
    CompressedClip {
        name: clip.name.clone(),
        frame_time: clip.frame_time,
        frame_count: clip.frames.len(),
        joints: clip.joints.clone(),
        tracks,
    }
}

pub fn decompress(cc: &CompressedClip) -> Result<Clip> {
    let n: usize = cc.joints.iter().map(|j| j.channels.len()).sum();
    if cc.tracks.len() != n {
        return Err(AnimError::Invalid(format!(
            "{} tracks for {n} channels",
            cc.tracks.len()
        )));
    }
    let mut frames = vec![vec![0.0; n]; cc.frame_count];
    for (c, t) in cc.tracks.iter().enumerate() {
        if t.keys.is_empty() || t.keys.len() != t.values.len() || t.bits == 0 || t.bits > 32 {
            return Err(AnimError::Invalid(format!("track {c} is malformed")));
        }
        let vals: Vec<f64> = t
            .values
            .iter()
            .map(|&q| dequantize(q, t.min, t.max, t.bits))
            .collect();
        let mut k = 0;
        for (f, frame) in frames.iter_mut().enumerate() {
            while k + 1 < t.keys.len() && (t.keys[k + 1] as usize) <= f {
                k += 1;
            }
            frame[c] = if k + 1 < t.keys.len() && (t.keys[k] as usize) <= f {
                let (a, b) = (t.keys[k] as f64, t.keys[k + 1] as f64);
                let s = (f as f64 - a) / (b - a);
                vals[k] + (vals[k + 1] - vals[k]) * s
            } else {
                vals[k]
            };
        }
    }
    Ok(Clip {
        name: cc.name.clone(),
        frame_time: cc.frame_time,
        joints: cc.joints.clone(),
        frames,
    })
}

/// Max/mean world-space joint distance between two clips with equal shape.
/// Returns (max, mean, joint, frame).
pub fn world_error(a: &Clip, b: &Clip) -> (f64, f64, usize, usize) {
    world_error_vs(&a.world_positions_flat(), a, b)
}

/// [`world_error`] against precomputed world positions of `a`
/// (`[frame * joints + joint]`).
fn world_error_vs(pa: &[Vec3], a: &Clip, b: &Clip) -> (f64, f64, usize, usize) {
    let offs = a.channel_offsets();
    let n = a.joints.len();
    let mut pb = vec![Vec3::ZERO; n];
    let mut rb = vec![Quat::IDENTITY; n];
    let mut cache = FkCache::default();
    let (mut max, mut sum, mut wj, mut wf) = (0.0f64, 0.0, 0, 0);
    for (f, fb) in b.frames.iter().take(a.frames.len()).enumerate() {
        b.fk_cached(fb, &offs, &mut pb, &mut rb, &mut cache);
        let pa = &pa[f * n..(f + 1) * n];
        for j in 0..n {
            let d = pa[j].distance(pb[j]);
            sum += d;
            if d > max {
                (max, wj, wf) = (d, j, f);
            }
        }
    }
    let count = (a.frames.len() * n).max(1) as f64;
    (max, sum / count, wj, wf)
}

pub fn compressed_bytes(cc: &CompressedClip) -> usize {
    let bits: usize = cc
        .tracks
        .iter()
        .map(|t| 64 + 8 + t.keys.len() * (16 + t.bits as usize))
        .sum();
    bits.div_ceil(8)
}

pub fn compress(clip: &Clip, opt: &CompressOptions) -> Result<(CompressedClip, CompressStats)> {
    clip.check_structure()?;
    if clip.frames.len() > u16::MAX as usize {
        return Err(AnimError::Invalid("too many frames (max 65535)".into()));
    }
    if !(opt.max_error > 0.0) || opt.bits == 0 || opt.bits > opt.max_bits || opt.max_bits > 24 {
        return Err(AnimError::Invalid(
            "need max_error > 0 and 1 <= bits <= max_bits <= 24".into(),
        ));
    }
    let reach = joint_reach(&clip.joints);
    // Split the error budget: half for curve fitting, half for quantization.
    let fit_budget = opt.max_error * 0.5;
    let (mut scale, mut bits) = (1.0, opt.bits);
    let mut best = None;
    // Per-channel series (with hull trees) and the source's world positions
    // do not change between iterations: compute them once.
    let series = channel_series(clip);
    let source_pos = clip.world_positions_flat();
    for it in 1..=opt.max_iterations.max(1) {
        let cc = encode(clip, &series, scale, bits, &reach, fit_budget);
        let back = decompress(&cc)?;
        let (max, mean, wj, wf) = world_error_vs(&source_pos, clip, &back);
        let ok = max <= opt.max_error;
        best = Some((cc, max, mean, wj, wf, it, ok));
        if ok {
            break;
        }
        // Tighten whichever stage is cheaper to tighten.
        if bits < opt.max_bits {
            bits += 2.min(opt.max_bits - bits);
        }
        scale *= 0.6;
    }
    let (cc, max, mean, wj, wf, iterations, ok) = best.expect("at least one iteration");
    let total_samples = clip.frames.len() * clip.channel_count();
    let original_bytes = total_samples * 4;
    let compressed = compressed_bytes(&cc);
    let stats = CompressStats {
        original_bytes,
        compressed_bytes: compressed,
        ratio: original_bytes as f64 / compressed.max(1) as f64,
        total_samples,
        kept_keys: cc.tracks.iter().map(|t| t.keys.len()).sum(),
        bits: cc.tracks.first().map(|t| t.bits).unwrap_or(bits),
        iterations,
        max_world_error: max,
        mean_world_error: mean,
        worst_joint: clip
            .joints
            .get(wj)
            .map(|j| j.name.clone())
            .unwrap_or_default(),
        worst_frame: wf,
        within_bound: ok,
    };
    Ok((cc, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::{synth_walk, WalkParams};

    #[test]
    fn rdp_keeps_corners_and_drops_lines() {
        let v: Vec<f64> = (0..21)
            .map(|i| if i <= 10 { i as f64 } else { 20.0 - i as f64 })
            .collect();
        let (mut s, mut k) = (Vec::new(), Vec::new());
        rdp_keys(&v, 0.01, &mut s, &mut k);
        assert_eq!(k, vec![0, 10, 20]);
    }

    /// The original full-scan RDP, kept as the reference.
    fn rdp_reference(values: &[f64], tol: f64) -> Vec<usize> {
        let n = values.len();
        let mut out = Vec::new();
        if n == 0 {
            return out;
        }
        out.push(0);
        if n == 1 {
            return out;
        }
        out.push(n - 1);
        let mut stack = vec![(0, n - 1)];
        while let Some((a, b)) = stack.pop() {
            let (va, vb) = (values[a], values[b]);
            let mut worst = (0.0f64, 0usize);
            for (i, &v) in values.iter().enumerate().take(b).skip(a + 1) {
                let t = (i - a) as f64 / (b - a) as f64;
                let e = (v - (va + (vb - va) * t)).abs();
                if e > worst.0 {
                    worst = (e, i);
                }
            }
            if worst.0 > tol {
                out.push(worst.1);
                stack.push((a, worst.1));
                stack.push((worst.1, b));
            }
        }
        out.sort_unstable();
        out
    }

    #[test]
    fn hull_tree_rdp_matches_full_scan() {
        let mut rng = crate::common::Rng::new(17);
        let mut series: Vec<Vec<f64>> = Vec::new();
        for n in [64usize, 65, 100, 1000, 3001] {
            // Periodic (the quadratic case), noisy, square wave (exact
            // ties), integer steps, constant, linear, spikes, huge offsets.
            series.push((0..n).map(|i| (i as f64 * 0.21).sin() * 30.0).collect());
            series.push((0..n).map(|_| rng.range(-5.0, 5.0)).collect());
            series.push(
                (0..n)
                    .map(|i| if (i / 7) % 2 == 0 { 1.0 } else { -1.0 })
                    .collect(),
            );
            series.push((0..n).map(|i| ((i * 37) % 11) as f64).collect());
            series.push(vec![2.5; n]);
            series.push((0..n).map(|i| i as f64 * 0.5 - 3.0).collect());
            series.push(
                (0..n)
                    .map(|i| if i % 97 == 3 { 50.0 } else { 0.0 })
                    .collect(),
            );
            series.push(
                (0..n)
                    .map(|i| 1e5 + (i as f64 * 0.05).cos() * 2.0 + i as f64 * 0.3)
                    .collect(),
            );
        }
        let (mut st, mut k) = (Vec::new(), Vec::new());
        for v in &series {
            for tol in [0.0, 1e-9, 0.01, 0.3, 2.0, 40.0] {
                rdp_keys(v, tol, &mut st, &mut k);
                assert_eq!(k, rdp_reference(v, tol), "n {} tol {tol}", v.len());
            }
        }
    }

    #[test]
    fn walk_compresses_within_bound() {
        let clip = synth_walk(&WalkParams {
            frames: 61,
            fps: 30.0,
            cycle: 1.0,
            step: 60.0,
            slide_speed: 0.0,
            noise_deg: 0.0,
            seed: 1,
        });
        let opt = CompressOptions {
            max_error: 0.5,
            bits: 12,
            max_bits: 16,
            max_iterations: 8,
        };
        let (cc, st) = compress(&clip, &opt).unwrap();
        assert!(st.within_bound, "{st:?}");
        assert!(st.ratio > 2.0, "{st:?}");
        let back = decompress(&cc).unwrap();
        assert!(world_error(&clip, &back).0 <= 0.5);
    }

    #[test]
    fn coarse_bits_fail_bound() {
        let clip = synth_walk(&WalkParams {
            frames: 31,
            fps: 30.0,
            cycle: 1.0,
            step: 60.0,
            slide_speed: 0.0,
            noise_deg: 0.0,
            seed: 1,
        });
        let opt = CompressOptions {
            max_error: 0.01,
            bits: 3,
            max_bits: 3,
            max_iterations: 3,
        };
        assert!(!compress(&clip, &opt).unwrap().1.within_bound);
    }
}
