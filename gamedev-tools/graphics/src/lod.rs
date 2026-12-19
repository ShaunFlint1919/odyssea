//! `gfx-lod`: mesh simplification with Garland–Heckbert quadric error
//! metrics (optimal vertex placement, boundary preservation, link-condition
//! and normal-flip checks), producing a LOD chain and measuring the
//! geometric deviation of each level against the source mesh.

use crate::common::{
    add, cross, dot, length, normalize, scale, sub, Corner, GfxError, Mesh, Result, V3,
};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

type Quadric = [f64; 10];

fn plane_quadric(n: V3, d: f64, w: f64) -> Quadric {
    let [a, b, c] = n;
    [
        a * a * w,
        a * b * w,
        a * c * w,
        a * d * w,
        b * b * w,
        b * c * w,
        b * d * w,
        c * c * w,
        c * d * w,
        d * d * w,
    ]
}

fn q_add(a: &Quadric, b: &Quadric) -> Quadric {
    let mut r = *a;
    for i in 0..10 {
        r[i] += b[i];
    }
    r
}

fn q_eval(q: &Quadric, p: V3) -> f64 {
    let [x, y, z] = p;
    q[0] * x * x
        + 2.0 * q[1] * x * y
        + 2.0 * q[2] * x * z
        + 2.0 * q[3] * x
        + q[4] * y * y
        + 2.0 * q[5] * y * z
        + 2.0 * q[6] * y
        + q[7] * z * z
        + 2.0 * q[8] * z
        + q[9]
}

/// Solve for the position minimising the quadric (Cramer's rule).
fn q_optimal(q: &Quadric) -> Option<V3> {
    let m = [[q[0], q[1], q[2]], [q[1], q[4], q[5]], [q[2], q[5], q[7]]];
    let b = [-q[3], -q[6], -q[8]];
    let det3 = |m: &[[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det3(&m);
    let scale_ref = q[0].abs() + q[4].abs() + q[7].abs();
    if d.abs() <= 1e-9 * scale_ref.powi(3).max(1e-30) {
        return None;
    }
    let mut r = [0.0; 3];
    for (c, out) in r.iter_mut().enumerate() {
        let mut mc = m;
        for row in 0..3 {
            mc[row][c] = b[row];
        }
        *out = det3(&mc) / d;
    }
    Some(r)
}

#[derive(Debug, Clone, Copy)]
struct Cand {
    cost: f64,
    u: u32,
    v: u32,
    ver_u: u32,
    ver_v: u32,
    p: V3,
}

/// Compact heap entry: the ordering key plus the slot holding the rest of
/// the candidate. Ordered exactly like the full candidate (cost, then u, v),
/// so the pop sequence is unchanged while sift moves touch 24 bytes.
#[derive(Debug, Clone, Copy)]
struct HeapKey {
    cost: f64,
    u: u32,
    v: u32,
    slot: u32,
}
impl PartialEq for HeapKey {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for HeapKey {}
impl PartialOrd for HeapKey {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for HeapKey {
    fn cmp(&self, o: &Self) -> Ordering {
        // Reverse for a min-heap; tie-break on indices for determinism.
        o.cost
            .total_cmp(&self.cost)
            .then_with(|| (o.u, o.v).cmp(&(self.u, self.v)))
    }
}

pub struct Simplifier {
    pos: Vec<V3>,
    q: Vec<Quadric>,
    vfaces: Vec<Vec<u32>>,
    faces: Vec<[u32; 3]>,
    face_alive: Vec<bool>,
    v_alive: Vec<bool>,
    version: Vec<u32>,
    heap: BinaryHeap<HeapKey>,
    /// Candidate payloads by heap slot, and slots free for reuse.
    slots: Vec<Cand>,
    free: Vec<u32>,
    pub live_faces: usize,
    nu: Vec<u32>,
    nv: Vec<u32>,
}

impl Simplifier {
    pub fn new(mesh: &Mesh, boundary_weight: f64) -> Self {
        let nvtx = mesh.positions.len();
        let faces: Vec<[u32; 3]> = mesh.tris.iter().map(|t| [t[0].v, t[1].v, t[2].v]).collect();
        let mut q = vec![[0.0; 10]; nvtx];
        let mut vfaces = vec![Vec::new(); nvtx];
        // Every (edge, face) incidence; grouped by edge, each run is one edge
        // with its use count and first (lowest-index) face.
        let mut inc: Vec<(u64, u32)> = Vec::with_capacity(faces.len() * 3);
        for (fi, f) in faces.iter().enumerate() {
            let [a, b, c] = f.map(|i| mesh.positions[i as usize]);
            let nraw = cross(sub(b, a), sub(c, a));
            let area = 0.5 * length(nraw);
            let n = normalize(nraw);
            let fq = plane_quadric(n, -dot(n, a), area);
            for k in 0..3 {
                let vi = f[k] as usize;
                q[vi] = q_add(&q[vi], &fq);
                vfaces[vi].push(fi as u32);
                let (x, y) = (f[k], f[(k + 1) % 3]);
                inc.push((((x.min(y) as u64) << 32) | x.max(y) as u64, fi as u32));
            }
        }
        // Stable sort on the packed (min, max) key keeps faces ascending
        // within each edge.
        inc.sort_by_key(|e| e.0);
        let mut sorted: Vec<((u32, u32), (u32, usize))> = Vec::with_capacity(inc.len() / 2 + 1);
        for &(key, fi) in &inc {
            let key = ((key >> 32) as u32, key as u32);
            match sorted.last_mut() {
                Some((k, (count, _))) if *k == key => *count += 1,
                _ => sorted.push((key, (1, fi as usize))),
            }
        }
        // Boundary edges: add a constraint plane perpendicular to the face.
        for &((x, y), (count, fi)) in &sorted {
            if count != 1 {
                continue;
            }
            let f = faces[fi];
            let [a, b, c] = f.map(|i| mesh.positions[i as usize]);
            let fnorm = normalize(cross(sub(b, a), sub(c, a)));
            let (px, py) = (mesh.positions[x as usize], mesh.positions[y as usize]);
            let ev = sub(py, px);
            let n = normalize(cross(ev, fnorm));
            let w = dot(ev, ev) * boundary_weight;
            let bq = plane_quadric(n, -dot(n, px), w);
            q[x as usize] = q_add(&q[x as usize], &bq);
            q[y as usize] = q_add(&q[y as usize], &bq);
        }
        let live = faces.len();
        let mut s = Simplifier {
            pos: mesh.positions.clone(),
            q,
            vfaces,
            face_alive: vec![true; faces.len()],
            faces,
            v_alive: vec![true; nvtx],
            version: vec![0; nvtx],
            heap: BinaryHeap::with_capacity(sorted.len() * 2),
            slots: Vec::with_capacity(sorted.len() * 2),
            free: Vec::new(),
            live_faces: live,
            nu: Vec::new(),
            nv: Vec::new(),
        };
        for ((x, y), _) in sorted {
            s.push_cand(x, y);
        }
        s
    }

    fn push_cand(&mut self, u: u32, v: u32) {
        let q = q_add(&self.q[u as usize], &self.q[v as usize]);
        let (pu, pv) = (self.pos[u as usize], self.pos[v as usize]);
        let mid = scale(add(pu, pv), 0.5);
        let mut best = (q_eval(&q, mid), mid);
        for p in [q_optimal(&q), Some(pu), Some(pv)].into_iter().flatten() {
            let c = q_eval(&q, p);
            if c < best.0 {
                best = (c, p);
            }
        }
        let c = Cand {
            cost: best.0.max(0.0),
            u,
            v,
            ver_u: self.version[u as usize],
            ver_v: self.version[v as usize],
            p: best.1,
        };
        let slot = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = c;
                i
            }
            None => {
                self.slots.push(c);
                (self.slots.len() - 1) as u32
            }
        };
        self.heap.push(HeapKey {
            cost: c.cost,
            u,
            v,
            slot,
        });
    }

    fn neighbors(&self, v: u32, out: &mut Vec<u32>) {
        out.clear();
        for &f in &self.vfaces[v as usize] {
            if self.face_alive[f as usize] {
                out.extend(self.faces[f as usize].iter().filter(|&&x| x != v));
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    fn valid(&mut self, c: &Cand) -> bool {
        let mut nu = std::mem::take(&mut self.nu);
        let mut nv = std::mem::take(&mut self.nv);
        self.neighbors(c.u, &mut nu);
        self.neighbors(c.v, &mut nv);
        let common = nu.iter().filter(|x| nv.binary_search(x).is_ok()).count();
        let shared = self.vfaces[c.u as usize]
            .iter()
            .filter(|&&f| self.face_alive[f as usize] && self.faces[f as usize].contains(&c.v))
            .count();
        self.nu = nu;
        self.nv = nv;
        if shared == 0 || common != shared {
            return false;
        }
        // Reject collapses that flip or degenerate any surviving face.
        for &w in &[c.u, c.v] {
            for &f in &self.vfaces[w as usize] {
                let fa = self.faces[f as usize];
                if !self.face_alive[f as usize] || (fa.contains(&c.u) && fa.contains(&c.v)) {
                    continue;
                }
                let p = fa.map(|i| self.pos[i as usize]);
                let old = cross(sub(p[1], p[0]), sub(p[2], p[0]));
                let moved = fa.map(|i| if i == w { c.p } else { self.pos[i as usize] });
                let new = cross(sub(moved[1], moved[0]), sub(moved[2], moved[0]));
                if dot(old, new) <= 0.05 * length(old) * length(new) || length(new) < 1e-12 {
                    return false;
                }
            }
        }
        true
    }

    fn collapse(&mut self, c: &Cand) {
        let (u, v) = (c.u as usize, c.v as usize);
        self.pos[u] = c.p;
        self.q[u] = q_add(&self.q[u], &self.q[v]);
        let vf = std::mem::take(&mut self.vfaces[v]);
        for &f in &vf {
            let fi = f as usize;
            if !self.face_alive[fi] {
                continue;
            }
            if self.faces[fi].contains(&c.u) {
                self.face_alive[fi] = false;
                self.live_faces -= 1;
            } else {
                for x in &mut self.faces[fi] {
                    if *x == c.v {
                        *x = c.u;
                    }
                }
                self.vfaces[u].push(f);
            }
        }
        let alive = &self.face_alive;
        self.vfaces[u].retain(|&f| alive[f as usize]);
        self.v_alive[v] = false;
        self.version[u] += 1;
        let mut nu = std::mem::take(&mut self.nu);
        self.neighbors(c.u, &mut nu);
        for &w in &nu {
            self.push_cand(c.u, w);
        }
        self.nu = nu;
    }

    /// Collapse edges until at most `target` faces remain (or no valid move).
    pub fn run_to(&mut self, target: usize) {
        while self.live_faces > target {
            let Some(key) = self.heap.pop() else { break };
            let c = self.slots[key.slot as usize];
            self.free.push(key.slot);
            let (u, v) = (c.u as usize, c.v as usize);
            if !self.v_alive[u]
                || !self.v_alive[v]
                || self.version[u] != c.ver_u
                || self.version[v] != c.ver_v
            {
                continue;
            }
            if self.valid(&c) {
                self.collapse(&c);
            }
        }
    }

    /// Compact the current state into a fresh mesh.
    pub fn snapshot(&self) -> Mesh {
        let mut remap = vec![u32::MAX; self.pos.len()];
        let mut m = Mesh::default();
        for (fi, f) in self.faces.iter().enumerate() {
            if !self.face_alive[fi] {
                continue;
            }
            let t = f.map(|v| {
                if remap[v as usize] == u32::MAX {
                    remap[v as usize] = m.positions.len() as u32;
                    m.positions.push(self.pos[v as usize]);
                }
                Corner {
                    v: remap[v as usize],
                    vt: None,
                }
            });
            m.tris.push(t);
        }
        m
    }
}

/// Closest-point distance from `p` to triangle `abc` (Ericson, RTCD 5.1.5).
pub fn point_tri_dist(p: V3, a: V3, b: V3, c: V3) -> f64 {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return length(ap);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return length(bp);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return length(sub(p, add(a, scale(ab, v))));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return length(cp);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return length(sub(p, add(a, scale(ac, w))));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return length(sub(p, add(b, scale(sub(c, b), w))));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    length(sub(p, add(a, add(scale(ab, v), scale(ac, w)))))
}

pub fn bbox_diagonal(m: &Mesh) -> f64 {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for p in &m.positions {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    if m.positions.is_empty() {
        0.0
    } else {
        length(sub(hi, lo))
    }
}

/// Bounding-volume hierarchy over triangles for exact nearest-surface
/// queries. Pruning is conservative (a node is skipped only when its box is
/// farther than the current best by a safety margin that dwarfs rounding
/// error), and near-degenerate triangles, whose closest-point arithmetic is
/// ill-conditioned, are always evaluated, so the minimum equals the
/// brute-force scan bit for bit.
struct TriBvh {
    nodes: Vec<BvhNode>,
    tris: Vec<[V3; 3]>,
    always: Vec<[V3; 3]>,
    margin: f64,
}

#[derive(Clone, Copy)]
struct BvhNode {
    lo: V3,
    hi: V3,
    /// Leaf: first triangle; inner: index of the left child (right = left + 1).
    first: u32,
    /// Leaf: triangle count; inner: 0.
    count: u32,
}

const BVH_LEAF: usize = 4;

impl TriBvh {
    fn new(m: &Mesh, extra_scale: f64) -> Self {
        let mut tris = Vec::with_capacity(m.tris.len());
        let mut always = Vec::new();
        let mut scale = extra_scale;
        for t in &m.tris {
            let v = t.map(|c| m.positions[c.v as usize]);
            for p in &v {
                for &c in p {
                    scale = scale.max(c.abs());
                }
            }
            let (ab, ac) = (sub(v[1], v[0]), sub(v[2], v[0]));
            let cr = cross(ab, ac);
            // `<=` would differ for NaN, so ask whether the well-conditioned
            // test fails.
            let well_shaped = dot(cr, cr) > 1e-6 * dot(ab, ab) * dot(ac, ac);
            let degenerate = !well_shaped;
            // A triangle with two bit-identical corners is safe to prune:
            // `point_tri_dist` then returns a corner distance, a point on an
            // edge, or NaN (which `min` ignores), never an interior solve.
            let same = |a: V3, b: V3| a.map(f64::to_bits) == b.map(f64::to_bits);
            let dup = same(v[0], v[1]) || same(v[1], v[2]) || same(v[0], v[2]);
            if (degenerate && !dup) || v.iter().flatten().any(|c| !c.is_finite()) {
                always.push(v);
            } else {
                tris.push(v);
            }
        }
        let margin = 1e-6 * scale.max(1e-300);
        let mut cents: Vec<(V3, u32)> = tris
            .iter()
            .enumerate()
            .map(|(i, v)| (scale3(add(add(v[0], v[1]), v[2])), i as u32))
            .collect();
        let mut nodes = Vec::with_capacity(2 * tris.len() / BVH_LEAF + 1);
        if !cents.is_empty() {
            nodes.push(BvhNode {
                lo: [0.0; 3],
                hi: [0.0; 3],
                first: 0,
                count: 0,
            });
            let mut stack = vec![(0usize, 0usize, cents.len())];
            while let Some((ni, s, e)) = stack.pop() {
                let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
                let (mut clo, mut chi) = ([f64::MAX; 3], [f64::MIN; 3]);
                for &(c, ti) in &cents[s..e] {
                    for p in &tris[ti as usize] {
                        for k in 0..3 {
                            lo[k] = lo[k].min(p[k]);
                            hi[k] = hi[k].max(p[k]);
                        }
                    }
                    for k in 0..3 {
                        clo[k] = clo[k].min(c[k]);
                        chi[k] = chi[k].max(c[k]);
                    }
                }
                if e - s <= BVH_LEAF {
                    nodes[ni] = BvhNode {
                        lo,
                        hi,
                        first: s as u32,
                        count: (e - s) as u32,
                    };
                    continue;
                }
                let ext = sub(chi, clo);
                let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] {
                    0
                } else if ext[1] >= ext[2] {
                    1
                } else {
                    2
                };
                let mid = s + (e - s) / 2;
                cents[s..e].select_nth_unstable_by(mid - s, |a, b| a.0[axis].total_cmp(&b.0[axis]));
                let left = nodes.len();
                nodes.push(nodes[ni]);
                nodes.push(nodes[ni]);
                nodes[ni] = BvhNode {
                    lo,
                    hi,
                    first: left as u32,
                    count: 0,
                };
                stack.push((left, s, mid));
                stack.push((left + 1, mid, e));
            }
        }
        let tris = cents.iter().map(|&(_, ti)| tris[ti as usize]).collect();
        TriBvh {
            nodes,
            tris,
            always,
            margin,
        }
    }

    fn box_dist2(n: &BvhNode, p: V3) -> f64 {
        let mut d2 = 0.0;
        for (k, &pk) in p.iter().enumerate() {
            let d = (n.lo[k] - pk).max(pk - n.hi[k]).max(0.0);
            d2 += d * d;
        }
        d2
    }

    /// Minimum of `point_tri_dist` over every triangle (`f64::MAX` if none).
    fn nearest(&self, p: V3, stack: &mut Vec<u32>) -> f64 {
        let mut best = f64::MAX;
        for t in &self.always {
            best = best.min(point_tri_dist(p, t[0], t[1], t[2]));
        }
        if self.nodes.is_empty() {
            return best;
        }
        let prune = |best: f64, d2: f64| {
            let r = best + self.margin;
            d2 > r * r
        };
        stack.clear();
        stack.push(0);
        while let Some(ni) = stack.pop() {
            let n = &self.nodes[ni as usize];
            if prune(best, Self::box_dist2(n, p)) {
                continue;
            }
            if n.count > 0 {
                let s = n.first as usize;
                for t in &self.tris[s..s + n.count as usize] {
                    best = best.min(point_tri_dist(p, t[0], t[1], t[2]));
                }
                continue;
            }
            let (l, r) = (n.first, n.first + 1);
            let dl = Self::box_dist2(&self.nodes[l as usize], p);
            let dr = Self::box_dist2(&self.nodes[r as usize], p);
            // Visit the nearer child first (pushed last).
            if dl <= dr {
                stack.push(r);
                stack.push(l);
            } else {
                stack.push(l);
                stack.push(r);
            }
        }
        best
    }
}

fn scale3(a: V3) -> V3 {
    scale(a, 1.0 / 3.0)
}

/// One-sided deviation: max / mean distance from (up to `samples`) source
/// vertices to the simplified surface.
pub fn deviation(src: &Mesh, simp: &Mesh, samples: usize) -> (f64, f64) {
    if simp.tris.is_empty() || src.positions.is_empty() {
        return (0.0, 0.0);
    }
    let step = src.positions.len().div_ceil(samples.max(1)).max(1);
    let mut scale = 0.0f64;
    for p in src.positions.iter().step_by(step) {
        for &c in p {
            if c.is_finite() {
                scale = scale.max(c.abs());
            }
        }
    }
    let bvh = TriBvh::new(simp, scale);
    let mut stack = Vec::with_capacity(64);
    let (mut max, mut sum, mut n) = (0.0f64, 0.0, 0usize);
    for p in src.positions.iter().step_by(step) {
        let best = if p.iter().all(|c| c.is_finite()) {
            bvh.nearest(*p, &mut stack)
        } else {
            deviation_brute(*p, simp)
        };
        max = max.max(best);
        sum += best;
        n += 1;
    }
    (max, sum / n as f64)
}

/// Reference scan over every triangle.
fn deviation_brute(p: V3, simp: &Mesh) -> f64 {
    let mut best = f64::MAX;
    for t in &simp.tris {
        let [a, b, c] = t.map(|c| simp.positions[c.v as usize]);
        best = best.min(point_tri_dist(p, a, b, c));
    }
    best
}

#[derive(Debug, Serialize)]
pub struct LodLevel {
    pub ratio: f64,
    pub triangles: usize,
    pub vertices: usize,
    pub max_error: f64,
    pub mean_error: f64,
    pub max_error_pct: f64,
}

/// Build LODs at the given ratios (each relative to the source triangle count).
pub fn build_lods(
    mesh: &Mesh,
    ratios: &[f64],
    boundary_weight: f64,
    samples: usize,
) -> Result<Vec<(LodLevel, Mesh)>> {
    if mesh.tris.is_empty() {
        return Err(GfxError::invalid("mesh has no faces"));
    }
    if ratios.iter().any(|r| !(0.0..=1.0).contains(r)) {
        return Err(GfxError::invalid("ratios must be within [0, 1]"));
    }
    let mut sorted = ratios.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let diag = bbox_diagonal(mesh).max(1e-12);
    let mut s = Simplifier::new(mesh, boundary_weight);
    let mut out = Vec::with_capacity(sorted.len());
    for r in sorted {
        s.run_to((mesh.tris.len() as f64 * r).round() as usize);
        let m = s.snapshot();
        let (max, mean) = deviation(mesh, &m, samples);
        out.push((
            LodLevel {
                ratio: r,
                triangles: m.tris.len(),
                vertices: m.positions.len(),
                max_error: max,
                mean_error: mean,
                max_error_pct: 100.0 * max / diag,
            },
            m,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Subdivided flat grid (n×n quads).
    fn grid(n: usize) -> Mesh {
        let mut m = Mesh::default();
        for y in 0..=n {
            for x in 0..=n {
                m.positions.push([x as f64, y as f64, 0.0]);
            }
        }
        let c = |v: usize| Corner {
            v: v as u32,
            vt: None,
        };
        for y in 0..n {
            for x in 0..n {
                let i = y * (n + 1) + x;
                m.tris.push([c(i), c(i + 1), c(i + n + 2)]);
                m.tris.push([c(i), c(i + n + 2), c(i + n + 1)]);
            }
        }
        m
    }

    #[test]
    fn quadric_optimum_is_plane_intersection() {
        let q = q_add(
            &q_add(
                &plane_quadric([1.0, 0.0, 0.0], -1.0, 1.0),
                &plane_quadric([0.0, 1.0, 0.0], -2.0, 1.0),
            ),
            &plane_quadric([0.0, 0.0, 1.0], -3.0, 1.0),
        );
        let p = q_optimal(&q).unwrap();
        assert!(
            (p[0] - 1.0).abs() < 1e-9 && (p[1] - 2.0).abs() < 1e-9 && (p[2] - 3.0).abs() < 1e-9
        );
        assert!(q_eval(&q, p).abs() < 1e-9);
    }

    #[test]
    fn flat_grid_simplifies_without_error() {
        let m = grid(8);
        let lods = build_lods(&m, &[0.5, 0.1], 100.0, 1000).unwrap();
        assert!(lods[0].0.triangles <= 64);
        assert!(lods[1].0.triangles < lods[0].0.triangles);
        for (l, mesh) in &lods {
            assert!(l.max_error < 1e-6, "{l:?}");
            // Boundary must survive: corners still present.
            assert!(mesh.positions.iter().any(|p| p[0] == 8.0 && p[1] == 8.0));
        }
    }

    #[test]
    fn bvh_deviation_matches_brute_force() {
        let mut rng = crate::common::Rng::new(9);
        let mut m = grid(12);
        for p in &mut m.positions {
            p[2] = (rng.next_f32() as f64 - 0.5) * 0.7;
        }
        // A degenerate (collinear) triangle and a sliver go to the brute list.
        m.positions.push([0.0, 0.0, 5.0]);
        m.positions.push([1.0, 1.0, 5.0]);
        m.positions.push([2.0, 2.0, 5.0]);
        let k = m.positions.len() as u32;
        let c = |v: u32| Corner { v, vt: None };
        m.tris.push([c(k - 3), c(k - 2), c(k - 1)]);
        m.tris.push([c(k - 3), c(k - 3), c(k - 1)]);
        m.tris.push([c(k - 2), c(k - 1), c(k - 1)]);
        m.tris.push([c(k - 1), c(5), c(k - 1)]);
        let bvh = TriBvh::new(&m, 20.0);
        let mut stack = Vec::new();
        for _ in 0..500 {
            let p = [
                (rng.next_f32() as f64) * 16.0 - 2.0,
                (rng.next_f32() as f64) * 16.0 - 2.0,
                (rng.next_f32() as f64) * 8.0 - 4.0,
            ];
            assert_eq!(
                bvh.nearest(p, &mut stack).to_bits(),
                deviation_brute(p, &m).to_bits()
            );
        }
    }

    #[test]
    fn point_triangle_distance_regions() {
        let (a, b, c) = ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!((point_tri_dist([0.2, 0.2, 1.0], a, b, c) - 1.0).abs() < 1e-12);
        assert!((point_tri_dist([-1.0, 0.0, 0.0], a, b, c) - 1.0).abs() < 1e-12);
        assert!((point_tri_dist([1.0, 1.0, 0.0], a, b, c) - 0.5f64.sqrt()).abs() < 1e-12);
    }
}
