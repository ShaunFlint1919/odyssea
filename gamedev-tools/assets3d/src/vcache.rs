//! Index-buffer analysis and optimisation: FIFO vertex-cache simulation
//! (ACMR / ATVR), Tom Forsyth's linear-speed vertex-cache reordering,
//! vertex-fetch reordering and a software-rasterised overdraw estimate.

use crate::common::V3;
use serde::Serialize;

/// Cache statistics for one index buffer.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct CacheStats {
    pub triangles: usize,
    pub unique_vertices: usize,
    pub transforms: usize,
    /// Average cache miss ratio: transforms / triangles (ideal ≈ 0.5).
    pub acmr: f64,
    /// Average transform to vertex ratio: transforms / unique vertices (ideal 1.0).
    pub atvr: f64,
}

/// Simulate a FIFO post-transform cache of `cache_size` entries.
pub fn analyze_fifo(indices: &[u32], vertex_count: usize, cache_size: usize) -> CacheStats {
    let mut stamp = vec![0u32; vertex_count];
    let mut used = vec![false; vertex_count];
    let cs = cache_size as u32;
    let mut time = cs + 1;
    let mut transforms = 0usize;
    let mut unique = 0usize;
    for &i in indices {
        let v = i as usize;
        if v >= vertex_count {
            continue;
        }
        if !used[v] {
            used[v] = true;
            unique += 1;
        }
        if time - stamp[v] > cs {
            stamp[v] = time;
            time += 1;
            transforms += 1;
        }
    }
    let tris = indices.len() / 3;
    CacheStats {
        triangles: tris,
        unique_vertices: unique,
        transforms,
        acmr: if tris > 0 {
            transforms as f64 / tris as f64
        } else {
            0.0
        },
        atvr: if unique > 0 {
            transforms as f64 / unique as f64
        } else {
            0.0
        },
    }
}

const MAX_CACHE: usize = 32;
const DECAY_POWER: f32 = 1.5;
const LAST_TRI_SCORE: f32 = 0.75;
const VALENCE_SCALE: f32 = 2.0;
const VALENCE_POWER: f32 = 0.5;

struct ScoreTables {
    cache: [f32; MAX_CACHE],
    valence: [f32; 64],
}

impl ScoreTables {
    fn new() -> Self {
        let mut cache = [0f32; MAX_CACHE];
        for (i, c) in cache.iter_mut().enumerate() {
            *c = if i < 3 {
                LAST_TRI_SCORE
            } else {
                let s = 1.0 / (MAX_CACHE - 3) as f32;
                (1.0 - (i - 3) as f32 * s).powf(DECAY_POWER)
            };
        }
        let mut valence = [0f32; 64];
        for (i, v) in valence.iter_mut().enumerate().skip(1) {
            *v = VALENCE_SCALE * (i as f32).powf(-VALENCE_POWER);
        }
        ScoreTables { cache, valence }
    }
    #[inline]
    fn score(&self, cache_pos: i32, remaining: u32) -> f32 {
        if remaining == 0 {
            return -1.0;
        }
        let c = if cache_pos >= 0 {
            self.cache[cache_pos as usize]
        } else {
            0.0
        };
        let v = if (remaining as usize) < 64 {
            self.valence[remaining as usize]
        } else {
            VALENCE_SCALE * (remaining as f32).powf(-VALENCE_POWER)
        };
        c + v
    }
}

/// Reorder triangles for post-transform cache efficiency (Forsyth 2006).
pub fn forsyth(indices: &[u32], vertex_count: usize) -> Vec<u32> {
    let tri_count = indices.len() / 3;
    if tri_count == 0 {
        return Vec::new();
    }
    let tables = ScoreTables::new();
    // CSR adjacency vertex → triangles.
    let mut remaining = vec![0u32; vertex_count];
    for &i in &indices[..tri_count * 3] {
        remaining[i as usize] += 1;
    }
    let mut offsets = vec![0u32; vertex_count + 1];
    for v in 0..vertex_count {
        offsets[v + 1] = offsets[v] + remaining[v];
    }
    let mut fill = offsets.clone();
    let mut adj = vec![0u32; tri_count * 3];
    for t in 0..tri_count {
        for k in 0..3 {
            let v = indices[t * 3 + k] as usize;
            adj[fill[v] as usize] = t as u32;
            fill[v] += 1;
        }
    }
    let mut cache_pos = vec![-1i32; vertex_count];
    let mut vscore: Vec<f32> = (0..vertex_count)
        .map(|v| tables.score(-1, remaining[v]))
        .collect();
    let mut tscore: Vec<f32> = (0..tri_count)
        .map(|t| (0..3).map(|k| vscore[indices[t * 3 + k] as usize]).sum())
        .collect();
    let mut emitted = vec![false; tri_count];
    let mut cache = [u32::MAX; MAX_CACHE + 3];
    let mut cache_len = 0usize;
    let mut new_cache = [u32::MAX; MAX_CACHE + 3];
    let mut out = Vec::with_capacity(tri_count * 3);
    let mut cursor = 0usize;
    let mut best_tri: Option<usize> = None;
    for _ in 0..tri_count {
        let t = match best_tri {
            Some(t) => t,
            None => {
                // Fallback: linear scan for the best remaining triangle.
                while cursor < tri_count && emitted[cursor] {
                    cursor += 1;
                }
                let mut bt = cursor;
                let mut bs = -1.0f32;
                for (u, &s) in tscore.iter().enumerate().skip(cursor) {
                    if !emitted[u] && s > bs {
                        bs = s;
                        bt = u;
                    }
                }
                bt
            }
        };
        emitted[t] = true;
        let tv = [indices[t * 3], indices[t * 3 + 1], indices[t * 3 + 2]];
        out.extend_from_slice(&tv);
        // Remove t from its vertices' adjacency.
        for &v in &tv {
            let v = v as usize;
            let start = offsets[v] as usize;
            let end = start + remaining[v] as usize;
            if let Some(p) = adj[start..end].iter().position(|&x| x as usize == t) {
                adj.swap(start + p, end - 1);
            }
            remaining[v] -= 1;
        }
        // New LRU cache: triangle's vertices first, then the old order.
        let mut n = 0;
        for &v in &tv {
            new_cache[n] = v;
            n += 1;
        }
        for &v in &cache[..cache_len] {
            if v != tv[0] && v != tv[1] && v != tv[2] {
                new_cache[n] = v;
                n += 1;
            }
        }
        // Update scores of every vertex that was or is in the cache.
        for (pos, &v) in new_cache[..n].iter().enumerate() {
            let p = if pos < MAX_CACHE { pos as i32 } else { -1 };
            cache_pos[v as usize] = p;
        }
        best_tri = None;
        let mut best_score = -1.0f32;
        for &v in &new_cache[..n] {
            let v = v as usize;
            let s = tables.score(cache_pos[v], remaining[v]);
            let delta = s - vscore[v];
            vscore[v] = s;
            let start = offsets[v] as usize;
            for &u in &adj[start..start + remaining[v] as usize] {
                let u = u as usize;
                tscore[u] += delta;
                if tscore[u] > best_score {
                    best_score = tscore[u];
                    best_tri = Some(u);
                }
            }
        }
        // Evicted vertices leave the cache.
        cache_len = n.min(MAX_CACHE);
        for &v in &new_cache[cache_len..n] {
            cache_pos[v as usize] = -1;
        }
        cache[..cache_len].copy_from_slice(&new_cache[..cache_len]);
    }
    out
}

/// Renumber vertices in first-use order. Returns (new indices, remap old→new
/// with `u32::MAX` for unused vertices, new vertex count).
pub fn fetch_remap(indices: &[u32], vertex_count: usize) -> (Vec<u32>, Vec<u32>, usize) {
    let mut remap = vec![u32::MAX; vertex_count];
    let mut next = 0u32;
    let mut out = Vec::with_capacity(indices.len());
    for &i in indices {
        let r = &mut remap[i as usize];
        if *r == u32::MAX {
            *r = next;
            next += 1;
        }
        out.push(*r);
    }
    (out, remap, next as usize)
}

/// Overdraw ratio (shaded fragments / covered pixels) averaged over 6
/// axis-aligned orthographic views, triangles drawn in index order.
pub fn overdraw(positions: &[V3], indices: &[u32], res: usize) -> f64 {
    if positions.is_empty() || indices.len() < 3 {
        return 1.0;
    }
    let mut mn = [f32::MAX; 3];
    let mut mx = [f32::MIN; 3];
    for p in positions {
        for c in 0..3 {
            mn[c] = mn[c].min(p[c]);
            mx[c] = mx[c].max(p[c]);
        }
    }
    let ext = (0..3)
        .map(|c| mx[c] - mn[c])
        .fold(0f32, f32::max)
        .max(1e-12);
    let mut depth = vec![f32::INFINITY; res * res];
    let (mut shaded, mut covered) = (0u64, 0u64);
    let r = res as f32;
    for axis in 0..3 {
        let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
        for dir in [1.0f32, -1.0] {
            depth.fill(f32::INFINITY);
            for t in indices.chunks_exact(3) {
                let mut s = [[0f32; 3]; 3];
                for k in 0..3 {
                    let p = positions[t[k] as usize];
                    s[k] = [
                        (p[ua] - mn[ua]) / ext * (r - 1.0),
                        (p[va] - mn[va]) / ext * (r - 1.0),
                        (p[axis] - mn[axis]) * dir,
                    ];
                }
                let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1])
                    - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
                if area.abs() < 1e-12 {
                    continue;
                }
                let x0 = s
                    .iter()
                    .map(|p| p[0])
                    .fold(f32::MAX, f32::min)
                    .floor()
                    .max(0.0) as usize;
                let x1 = s
                    .iter()
                    .map(|p| p[0])
                    .fold(f32::MIN, f32::max)
                    .ceil()
                    .min(r - 1.0) as usize;
                let y0 = s
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::MAX, f32::min)
                    .floor()
                    .max(0.0) as usize;
                let y1 = s
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::MIN, f32::max)
                    .ceil()
                    .min(r - 1.0) as usize;
                let inv = 1.0 / area;
                for y in y0..=y1 {
                    let py = y as f32;
                    for x in x0..=x1 {
                        let px = x as f32;
                        let w0 = ((s[1][0] - px) * (s[2][1] - py)
                            - (s[2][0] - px) * (s[1][1] - py))
                            * inv;
                        let w1 = ((s[2][0] - px) * (s[0][1] - py)
                            - (s[0][0] - px) * (s[2][1] - py))
                            * inv;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let z = w0 * s[0][2] + w1 * s[1][2] + w2 * s[2][2];
                        let d = &mut depth[y * res + x];
                        if z < *d {
                            if d.is_infinite() {
                                covered += 1;
                            }
                            *d = z;
                            shaded += 1;
                        }
                    }
                }
            }
        }
    }
    if covered == 0 {
        1.0
    } else {
        shaded as f64 / covered as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Rng;

    fn grid(n: u32) -> (Vec<V3>, Vec<u32>) {
        let mut pos = Vec::new();
        for y in 0..=n {
            for x in 0..=n {
                pos.push([x as f32, y as f32, 0.0]);
            }
        }
        let mut idx = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let a = y * (n + 1) + x;
                idx.extend_from_slice(&[a, a + 1, a + n + 1, a + 1, a + n + 2, a + n + 1]);
            }
        }
        (pos, idx)
    }

    #[test]
    fn forsyth_improves_shuffled_grid() {
        let (pos, idx) = grid(30);
        let mut tris: Vec<[u32; 3]> = idx.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        Rng::new(1).shuffle(&mut tris);
        let shuffled: Vec<u32> = tris.iter().flatten().copied().collect();
        let before = analyze_fifo(&shuffled, pos.len(), 16);
        let opt = forsyth(&shuffled, pos.len());
        let after = analyze_fifo(&opt, pos.len(), 16);
        assert!(
            after.acmr < 0.8 && after.acmr < before.acmr * 0.5,
            "{before:?} {after:?}"
        );
        // Same triangle multiset.
        let mut a: Vec<[u32; 3]> = tris.clone();
        let mut b: Vec<[u32; 3]> = opt.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        a.sort();
        b.sort();
        assert_eq!(a, b);
    }

    #[test]
    fn fifo_counts_and_fetch_remap() {
        let s = analyze_fifo(&[0, 1, 2, 0, 2, 3], 4, 16);
        assert_eq!(s.transforms, 4);
        assert_eq!(s.unique_vertices, 4);
        let (idx, remap, n) = fetch_remap(&[5, 3, 4, 3], 6);
        assert_eq!(idx, vec![0, 1, 2, 1]);
        assert_eq!(remap[5], 0);
        assert_eq!(n, 3);
    }

    #[test]
    fn overdraw_of_flat_grid_is_low() {
        let (pos, idx) = grid(8);
        let o = overdraw(&pos, &idx, 64);
        assert!((1.0..1.3).contains(&o), "{o}");
    }
}
