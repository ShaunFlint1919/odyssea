//! Meshlet builder for mesh-shader / cluster pipelines: greedy
//! adjacency-driven clustering under vertex and triangle limits, bounding
//! spheres (Ritter) and normal cones for cluster back-face culling.

use crate::common::{add, cross, dot, length, normalize, scale, sub, V3};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Meshlet {
    /// Global vertex indices referenced by this meshlet.
    pub vertices: Vec<u32>,
    /// Triangles as local indices into `vertices`.
    pub triangles: Vec<[u8; 3]>,
    pub center: V3,
    pub radius: f32,
    pub cone_axis: V3,
    /// Sine of the normal-cone spread: the cluster is back-facing when
    /// dot(normalize(center - eye), axis) >= cutoff (plus a radius margin).
    /// 1.0 means the cone is too wide to ever cull.
    pub cone_cutoff: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_vertices: usize,
    pub max_triangles: usize,
    /// Weight of normal coherence vs. spatial compactness in [0, 1].
    pub cone_weight: f32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_vertices: 64,
            max_triangles: 124,
            cone_weight: 0.25,
        }
    }
}

fn tri_normal(p: &[V3], t: &[u32]) -> V3 {
    let a = p[t[0] as usize];
    normalize(cross(sub(p[t[1] as usize], a), sub(p[t[2] as usize], a)))
}

fn tri_centroid(p: &[V3], t: &[u32]) -> V3 {
    scale(
        add(add(p[t[0] as usize], p[t[1] as usize]), p[t[2] as usize]),
        1.0 / 3.0,
    )
}

struct Builder<'a> {
    pos: &'a [V3],
    idx: &'a [u32],
    lim: Limits,
    local: Vec<u8>,
    verts: Vec<u32>,
    tris: Vec<[u8; 3]>,
    center_acc: V3,
    normal_acc: V3,
    out: Vec<Meshlet>,
}

impl Builder<'_> {
    fn missing(&self, t: usize) -> usize {
        (0..3)
            .filter(|&k| self.local[self.idx[t * 3 + k] as usize] == u8::MAX)
            .count()
    }

    fn fits(&self, t: usize) -> bool {
        self.verts.len() + self.missing(t) <= self.lim.max_vertices
            && self.tris.len() < self.lim.max_triangles
    }

    fn push(&mut self, t: usize) {
        let mut lt = [0u8; 3];
        for (k, l) in lt.iter_mut().enumerate() {
            let v = self.idx[t * 3 + k] as usize;
            if self.local[v] == u8::MAX {
                self.local[v] = self.verts.len() as u8;
                self.verts.push(v as u32);
            }
            *l = self.local[v];
        }
        self.tris.push(lt);
        let tv = &self.idx[t * 3..t * 3 + 3];
        self.center_acc = add(self.center_acc, tri_centroid(self.pos, tv));
        self.normal_acc = add(self.normal_acc, tri_normal(self.pos, tv));
    }

    fn flush(&mut self) {
        if self.tris.is_empty() {
            return;
        }
        for &v in &self.verts {
            self.local[v as usize] = u8::MAX;
        }
        let (center, radius) = bounding_sphere(self.pos, &self.verts);
        let axis = normalize(self.normal_acc);
        let mut mind = 1.0f32;
        for t in &self.tris {
            let g = [
                self.verts[t[0] as usize],
                self.verts[t[1] as usize],
                self.verts[t[2] as usize],
            ];
            let n = tri_normal(self.pos, &g);
            if length(n) > 0.0 {
                mind = mind.min(dot(n, axis));
            }
        }
        let cutoff = if length(axis) == 0.0 || mind <= 0.1 {
            1.0
        } else {
            (1.0 - mind * mind).max(0.0).sqrt()
        };
        self.out.push(Meshlet {
            vertices: std::mem::take(&mut self.verts),
            triangles: std::mem::take(&mut self.tris),
            center,
            radius,
            cone_axis: axis,
            cone_cutoff: cutoff,
        });
        self.center_acc = [0.0; 3];
        self.normal_acc = [0.0; 3];
    }
}

/// Ritter's bounding sphere over a vertex subset.
pub fn bounding_sphere(pos: &[V3], verts: &[u32]) -> (V3, f32) {
    if verts.is_empty() {
        return ([0.0; 3], 0.0);
    }
    let p0 = pos[verts[0] as usize];
    let far = |from: V3| {
        verts
            .iter()
            .map(|&v| pos[v as usize])
            .fold((from, -1.0f32), |b, p| {
                let d = length(sub(p, from));
                if d > b.1 {
                    (p, d)
                } else {
                    b
                }
            })
            .0
    };
    let a = far(p0);
    let b = far(a);
    let mut c = scale(add(a, b), 0.5);
    let mut r = length(sub(b, a)) * 0.5;
    for &v in verts {
        let p = pos[v as usize];
        let d = length(sub(p, c));
        if d > r {
            let nr = (r + d) * 0.5;
            c = add(c, scale(sub(p, c), (nr - r) / d));
            r = nr;
        }
    }
    (c, r)
}

/// Build meshlets from an indexed triangle list.
pub fn build(pos: &[V3], idx: &[u32], lim: Limits) -> Vec<Meshlet> {
    let lim = Limits {
        max_vertices: lim.max_vertices.clamp(3, 255),
        max_triangles: lim.max_triangles.clamp(1, 512),
        cone_weight: lim.cone_weight.clamp(0.0, 1.0),
    };
    let tri_count = idx.len() / 3;
    let vc = pos.len();
    // CSR adjacency.
    let mut deg = vec![0u32; vc + 1];
    for &i in &idx[..tri_count * 3] {
        deg[i as usize + 1] += 1;
    }
    for v in 0..vc {
        deg[v + 1] += deg[v];
    }
    let mut fill = deg.clone();
    let mut adj = vec![0u32; tri_count * 3];
    for t in 0..tri_count {
        for k in 0..3 {
            let v = idx[t * 3 + k] as usize;
            adj[fill[v] as usize] = t as u32;
            fill[v] += 1;
        }
    }
    let mut used = vec![false; tri_count];
    let mut b = Builder {
        pos,
        idx,
        lim,
        local: vec![u8::MAX; vc],
        verts: Vec::with_capacity(lim.max_vertices),
        tris: Vec::with_capacity(lim.max_triangles),
        center_acc: [0.0; 3],
        normal_acc: [0.0; 3],
        out: Vec::new(),
    };
    let mut cursor = 0;
    for _ in 0..tri_count {
        // Best adjacent unused triangle: fewest new vertices, then compactness.
        let mut best: Option<(usize, f32)> = None;
        if !b.tris.is_empty() {
            let n = b.tris.len() as f32;
            let center = scale(b.center_acc, 1.0 / n);
            let axis = normalize(b.normal_acc);
            let radius = 1e-6f32.max(length(sub(pos[b.verts[0] as usize], center)));
            for &v in &b.verts {
                let v = v as usize;
                for &t in &adj[deg[v] as usize..deg[v + 1] as usize] {
                    let t = t as usize;
                    if used[t] {
                        continue;
                    }
                    let tv = &idx[t * 3..t * 3 + 3];
                    let dist = length(sub(tri_centroid(pos, tv), center)) / radius;
                    let spread = 1.0 - dot(tri_normal(pos, tv), axis);
                    let score = b.missing(t) as f32 * 4.0
                        + (1.0 - lim.cone_weight) * dist
                        + lim.cone_weight * spread;
                    if best.is_none_or(|(bt, bs)| score < bs || (score == bs && t < bt)) {
                        best = Some((t, score));
                    }
                }
            }
        }
        let t = match best {
            Some((t, _)) => t,
            None => {
                while used[cursor] {
                    cursor += 1;
                }
                cursor
            }
        };
        if !b.fits(t) {
            b.flush();
        }
        b.push(t);
        used[t] = true;
    }
    b.flush();
    b.out
}

#[derive(Clone, Debug, Serialize)]
pub struct MeshletStats {
    pub meshlets: usize,
    pub triangles: usize,
    pub avg_vertices: f64,
    pub avg_triangles: f64,
    /// Average triangles / max_triangles.
    pub triangle_fill: f64,
    /// Sum of meshlet vertex counts / unique vertices (duplication overhead).
    pub vertex_duplication: f64,
    /// Fraction of meshlets whose normal cone can ever cull.
    pub cullable_cones: f64,
    pub avg_radius: f64,
}

pub fn stats(ms: &[Meshlet], unique_vertices: usize, lim: Limits) -> MeshletStats {
    let n = ms.len().max(1) as f64;
    let tris: usize = ms.iter().map(|m| m.triangles.len()).sum();
    let verts: usize = ms.iter().map(|m| m.vertices.len()).sum();
    MeshletStats {
        meshlets: ms.len(),
        triangles: tris,
        avg_vertices: verts as f64 / n,
        avg_triangles: tris as f64 / n,
        triangle_fill: tris as f64 / n / lim.max_triangles as f64,
        vertex_duplication: verts as f64 / unique_vertices.max(1) as f64,
        cullable_cones: ms.iter().filter(|m| m.cone_cutoff < 1.0).count() as f64 / n,
        avg_radius: ms.iter().map(|m| m.radius as f64).sum::<f64>() / n,
    }
}

/// Verify limits, coverage (each triangle exactly once) and bounds.
pub fn verify(pos: &[V3], idx: &[u32], ms: &[Meshlet], lim: Limits) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen: Vec<[u32; 3]> = Vec::with_capacity(idx.len() / 3);
    for (i, m) in ms.iter().enumerate() {
        if m.vertices.len() > lim.max_vertices || m.triangles.len() > lim.max_triangles {
            errs.push(format!("meshlet {i} exceeds limits"));
        }
        for &v in &m.vertices {
            if length(sub(pos[v as usize], m.center)) > m.radius * 1.0001 + 1e-5 {
                errs.push(format!("meshlet {i}: vertex {v} outside bounding sphere"));
                break;
            }
        }
        for t in &m.triangles {
            let mut g = [
                m.vertices[t[0] as usize],
                m.vertices[t[1] as usize],
                m.vertices[t[2] as usize],
            ];
            let r = (0..3).min_by_key(|&k| g[k]).unwrap_or(0);
            g.rotate_left(r);
            seen.push(g);
        }
    }
    let mut want: Vec<[u32; 3]> = idx
        .chunks_exact(3)
        .map(|c| {
            let mut g = [c[0], c[1], c[2]];
            let r = (0..3).min_by_key(|&k| g[k]).unwrap_or(0);
            g.rotate_left(r);
            g
        })
        .collect();
    seen.sort_unstable();
    want.sort_unstable();
    if seen != want {
        errs.push("meshlet triangles do not match the input triangle set".into());
    }
    errs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sphere(seg: u32) -> (Vec<V3>, Vec<u32>) {
        let mut pos = Vec::new();
        for i in 0..=seg {
            let th = std::f32::consts::PI * i as f32 / seg as f32;
            for j in 0..=seg * 2 {
                let ph = std::f32::consts::PI * j as f32 / seg as f32;
                pos.push([th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin()]);
            }
        }
        let w = seg * 2 + 1;
        let mut idx = Vec::new();
        for i in 0..seg {
            for j in 0..seg * 2 {
                let a = i * w + j;
                idx.extend_from_slice(&[a, a + 1, a + w, a + 1, a + w + 1, a + w]);
            }
        }
        (pos, idx)
    }

    #[test]
    fn covers_all_triangles_within_limits() {
        let (pos, idx) = sphere(16);
        let lim = Limits {
            max_vertices: 64,
            max_triangles: 126,
            cone_weight: 0.25,
        };
        let ms = build(&pos, &idx, lim);
        assert!(verify(&pos, &idx, &ms, lim).is_empty());
        let st = stats(&ms, pos.len(), lim);
        assert_eq!(st.triangles, idx.len() / 3);
        assert!(st.triangle_fill > 0.5, "{st:?}");
    }

    #[test]
    fn cones_on_flat_patch_are_tight() {
        let pos = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let idx = vec![0, 1, 2, 0, 2, 3];
        let ms = build(&pos, &idx, Limits::default());
        assert_eq!(ms.len(), 1);
        assert!(ms[0].cone_cutoff < 0.01);
        assert!((ms[0].cone_axis[2] - 1.0).abs() < 1e-5);
        assert!((ms[0].radius - 0.5f32.sqrt()).abs() < 1e-4);
    }
}
