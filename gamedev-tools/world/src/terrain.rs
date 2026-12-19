//! Heightmap generation: fBm / ridged noise, droplet hydraulic erosion and thermal erosion.

use crate::common::{normalize, Grid, Rng, ValueNoise};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoiseKind {
    Fbm,
    Ridged,
    /// Blend of fBm lowlands and ridged mountains.
    Mixed,
}

#[derive(Debug, Clone)]
pub struct TerrainParams {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    pub scale: f64,
    pub octaves: u32,
    pub kind: NoiseKind,
    pub droplets: usize,
    pub thermal_iters: usize,
    /// Talus angle as max height difference per cell (normalised height units).
    pub talus: f64,
    pub sea_level: f64,
}

impl Default for TerrainParams {
    fn default() -> Self {
        TerrainParams {
            width: 256,
            height: 256,
            seed: 1,
            scale: 96.0,
            octaves: 6,
            kind: NoiseKind::Mixed,
            droplets: 20_000,
            thermal_iters: 10,
            talus: 0.008,
            sea_level: 0.35,
        }
    }
}

/// Base noise field, normalised to [0, 1].
pub fn base_heightmap(p: &TerrainParams) -> Grid<f64> {
    let noise = ValueNoise::new(p.seed);
    let ridge = ValueNoise::new(p.seed ^ 0xA5A5_5A5A);
    let mut g = Grid::new(p.width, p.height, 0.0);
    for y in 0..p.height {
        for x in 0..p.width {
            let (fx, fy) = (x as f64 / p.scale, y as f64 / p.scale);
            let v = match p.kind {
                NoiseKind::Fbm => noise.fbm(fx, fy, p.octaves, 2.0, 0.5) * 0.5 + 0.5,
                NoiseKind::Ridged => ridge.ridged(fx, fy, p.octaves, 2.0, 0.5),
                NoiseKind::Mixed => {
                    let base = noise.fbm(fx, fy, p.octaves, 2.0, 0.5) * 0.5 + 0.5;
                    let mask = ((base - 0.45) * 4.0).clamp(0.0, 1.0);
                    base * 0.7 + mask * ridge.ridged(fx, fy, p.octaves, 2.0, 0.5) * 0.5
                }
            };
            g.set(x, y, v);
        }
    }
    normalize(&mut g.data);
    g
}

/// Height and gradient at a fractional position via bilinear interpolation.
fn height_grad(g: &Grid<f64>, px: f64, py: f64) -> (f64, f64, f64) {
    let x = px as usize;
    let y = py as usize;
    let (u, v) = (px - x as f64, py - y as f64);
    let h00 = *g.get(x, y);
    let h10 = *g.get(x + 1, y);
    let h01 = *g.get(x, y + 1);
    let h11 = *g.get(x + 1, y + 1);
    let gx = (h10 - h00) * (1.0 - v) + (h11 - h01) * v;
    let gy = (h01 - h00) * (1.0 - u) + (h11 - h10) * u;
    let h = h00 * (1.0 - u) * (1.0 - v) + h10 * u * (1.0 - v) + h01 * (1.0 - u) * v + h11 * u * v;
    (h, gx, gy)
}

/// Droplet-based hydraulic erosion (in place). Returns total sediment moved.
pub fn hydraulic_erosion(g: &mut Grid<f64>, droplets: usize, seed: u64) -> f64 {
    const INERTIA: f64 = 0.05;
    const CAPACITY: f64 = 4.0;
    const MIN_CAP: f64 = 0.01;
    const DEPOSIT: f64 = 0.3;
    const ERODE: f64 = 0.3;
    const EVAP: f64 = 0.02;
    const GRAVITY: f64 = 4.0;
    const MAX_STEPS: usize = 64;
    if g.w < 3 || g.h < 3 {
        return 0.0;
    }
    let mut rng = Rng::new(seed ^ 0xE205_1011);
    let mut moved = 0.0;
    let (wmax, hmax) = ((g.w - 2) as f64, (g.h - 2) as f64);
    for _ in 0..droplets {
        let mut px = rng.range_f64(0.0, wmax);
        let mut py = rng.range_f64(0.0, hmax);
        let (mut dx, mut dy) = (0.0f64, 0.0f64);
        let (mut speed, mut water, mut sediment) = (1.0f64, 1.0f64, 0.0f64);
        for _ in 0..MAX_STEPS {
            let (cx, cy) = (px as usize, py as usize);
            let (u, v) = (px - cx as f64, py - cy as f64);
            let (h, gx, gy) = height_grad(g, px, py);
            dx = dx * INERTIA - gx * (1.0 - INERTIA);
            dy = dy * INERTIA - gy * (1.0 - INERTIA);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1e-12 {
                break;
            }
            dx /= len;
            dy /= len;
            let (nx, ny) = (px + dx, py + dy);
            if nx < 0.0 || ny < 0.0 || nx >= wmax || ny >= hmax {
                break;
            }
            let (nh, _, _) = height_grad(g, nx, ny);
            let dh = nh - h;
            let cap = (-dh).max(MIN_CAP * 0.01) * speed * water * CAPACITY;
            let weights = [
                (cx, cy, (1.0 - u) * (1.0 - v)),
                (cx + 1, cy, u * (1.0 - v)),
                (cx, cy + 1, (1.0 - u) * v),
                (cx + 1, cy + 1, u * v),
            ];
            if sediment > cap || dh > 0.0 {
                let amount = if dh > 0.0 {
                    dh.min(sediment)
                } else {
                    (sediment - cap) * DEPOSIT
                };
                sediment -= amount;
                for &(x, y, w) in &weights {
                    let i = g.idx(x, y);
                    g.data[i] += amount * w;
                }
            } else {
                let amount = ((cap - sediment) * ERODE).min(-dh);
                for &(x, y, w) in &weights {
                    let i = g.idx(x, y);
                    g.data[i] -= amount * w;
                }
                sediment += amount;
                moved += amount;
            }
            speed = (speed * speed + dh * -GRAVITY).max(0.0).sqrt();
            water *= 1.0 - EVAP;
            px = nx;
            py = ny;
        }
    }
    moved
}

/// Thermal erosion: material slides to lower neighbours when slope exceeds `talus`.
/// Uses a double buffer so the result does not depend on traversal order.
///
/// Implemented as two passes per iteration: (1) each cell's outflow `moving`
/// and slope sum `total`; (2) each cell gathers its own loss and its neighbours'
/// contributions in ascending source-index order, which is exactly the order in which the
/// original row-major scatter loop added them, so the floating-point result is identical.
pub fn thermal_erosion(g: &mut Grid<f64>, iterations: usize, talus: f64) {
    let (w, h) = (g.w, g.h);
    if w == 0 || h == 0 {
        return;
    }
    // Per cell: (moving, total); total <= 0 means the cell sheds nothing.
    let mut flow = vec![(0.0f64, 0.0f64); g.data.len()];
    let mut next = vec![0.0f64; g.data.len()];
    for _ in 0..iterations {
        let hs = &g.data;
        for (y, row) in flow.chunks_mut(w).enumerate() {
            thermal_flow_row(hs, w, h, y, talus, row);
        }
        for (y, row) in next.chunks_mut(w).enumerate() {
            thermal_gather_row(hs, &flow, w, h, y, talus, row);
        }
        std::mem::swap(&mut g.data, &mut next);
    }
}

/// Outflow of one cell; `nb` yields neighbour heights in N8 order
/// ((1,0),(-1,0),(0,1),(0,-1),(1,1),(-1,1),(1,-1),(-1,-1)), skipping out-of-bounds ones.
#[inline(always)]
fn thermal_flow_cell(hv: f64, talus: f64, nb: impl Iterator<Item = f64>) -> (f64, f64) {
    let mut total = 0.0;
    let mut max_diff = 0.0f64;
    for hn in nb {
        let d = hv - hn;
        if d > talus {
            total += d;
            max_diff = max_diff.max(d);
        }
    }
    if total <= 0.0 {
        (0.0, 0.0)
    } else {
        (0.5 * (max_diff - talus), total)
    }
}

fn thermal_flow_row(hs: &[f64], w: usize, h: usize, y: usize, talus: f64, out: &mut [(f64, f64)]) {
    const N8: [(i64, i64); 8] = crate::common::N8;
    let general = |x: usize| {
        let nb = N8.iter().filter_map(move |&(ox, oy)| {
            let (nx, ny) = (x as i64 + ox, y as i64 + oy);
            if nx < 0 || ny < 0 || nx as usize >= w || ny as usize >= h {
                None
            } else {
                Some(hs[ny as usize * w + nx as usize])
            }
        });
        thermal_flow_cell(hs[y * w + x], talus, nb)
    };
    if y == 0 || y + 1 >= h || w < 3 {
        for (x, o) in out.iter_mut().enumerate() {
            *o = general(x);
        }
        return;
    }
    out[0] = general(0);
    out[w - 1] = general(w - 1);
    let (up, mid, dn) = (
        &hs[(y - 1) * w..y * w],
        &hs[y * w..(y + 1) * w],
        &hs[(y + 1) * w..(y + 2) * w],
    );
    for x in 1..w - 1 {
        let nb = [
            mid[x + 1],
            mid[x - 1],
            dn[x],
            up[x],
            dn[x + 1],
            dn[x - 1],
            up[x + 1],
            up[x - 1],
        ];
        out[x] = thermal_flow_cell(mid[x], talus, nb.into_iter());
    }
}

/// New height of one cell: its own loss and its neighbours' deposits, added in ascending
/// source-index order (the order of the original row-major scatter).
fn thermal_gather_row(
    hs: &[f64],
    flow: &[(f64, f64)],
    w: usize,
    h: usize,
    y: usize,
    talus: f64,
    out: &mut [f64],
) {
    let general = |x: usize| {
        let j = y * w + x;
        let hj = hs[j];
        let mut acc = 0.0f64;
        for sy in y.saturating_sub(1)..(y + 2).min(h) {
            for sx in x.saturating_sub(1)..(x + 2).min(w) {
                let s = sy * w + sx;
                let (moving, total) = flow[s];
                if total <= 0.0 {
                    continue;
                }
                if s == j {
                    acc -= moving;
                } else {
                    let d = hs[s] - hj;
                    if d > talus {
                        acc += moving * d / total;
                    }
                }
            }
        }
        hj + acc
    };
    if y == 0 || y + 1 >= h || w < 3 {
        for (x, o) in out.iter_mut().enumerate() {
            *o = general(x);
        }
        return;
    }
    out[0] = general(0);
    out[w - 1] = general(w - 1);
    let row = |r: usize| (&hs[r * w..(r + 1) * w], &flow[r * w..(r + 1) * w]);
    let (hu, fu) = row(y - 1);
    let (hm, fm) = row(y);
    let (hd, fd) = row(y + 1);
    for x in 1..w - 1 {
        let hj = hm[x];
        let mut acc = 0.0f64;
        let mut add = |hsrc: f64, (moving, total): (f64, f64)| {
            if total > 0.0 {
                let d = hsrc - hj;
                if d > talus {
                    acc += moving * d / total;
                }
            }
        };
        add(hu[x - 1], fu[x - 1]);
        add(hu[x], fu[x]);
        add(hu[x + 1], fu[x + 1]);
        add(hm[x - 1], fm[x - 1]);
        let (own_moving, own_total) = fm[x];
        if own_total > 0.0 {
            acc -= own_moving;
        }
        let mut add = |hsrc: f64, (moving, total): (f64, f64)| {
            if total > 0.0 {
                let d = hsrc - hj;
                if d > talus {
                    acc += moving * d / total;
                }
            }
        };
        add(hm[x + 1], fm[x + 1]);
        add(hd[x - 1], fd[x - 1]);
        add(hd[x], fd[x]);
        add(hd[x + 1], fd[x + 1]);
        out[x] = hj + acc;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TerrainStats {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub water_coverage: f64,
    /// Slope histogram (degrees, assuming `vertical_scale` world units per unit height
    /// and 1 world unit per cell) with buckets [0,5),[5,10),...,[40,45),[45,90].
    pub slope_histogram: Vec<SlopeBucket>,
    pub sediment_moved: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlopeBucket {
    pub from_deg: u32,
    pub to_deg: u32,
    pub fraction: f64,
}

/// Slope in degrees at a cell, using central differences.
pub fn slope_deg(g: &Grid<f64>, x: usize, y: usize, vertical_scale: f64) -> f64 {
    let xl = x.saturating_sub(1);
    let xr = (x + 1).min(g.w - 1);
    let yu = y.saturating_sub(1);
    let yd = (y + 1).min(g.h - 1);
    let dx = (*g.get(xr, y) - *g.get(xl, y)) * vertical_scale / ((xr - xl).max(1) as f64);
    let dy = (*g.get(x, yd) - *g.get(x, yu)) * vertical_scale / ((yd - yu).max(1) as f64);
    (dx * dx + dy * dy).sqrt().atan().to_degrees()
}

pub fn compute_stats(
    g: &Grid<f64>,
    p: &TerrainParams,
    vertical_scale: f64,
    moved: f64,
) -> TerrainStats {
    let n = g.data.len().max(1) as f64;
    let (mut lo, mut hi, mut sum, mut water) = (f64::MAX, f64::MIN, 0.0, 0usize);
    for &v in &g.data {
        lo = lo.min(v);
        hi = hi.max(v);
        sum += v;
        if v < p.sea_level {
            water += 1;
        }
    }
    let mut buckets = [0usize; 10];
    for y in 0..g.h {
        for x in 0..g.w {
            let s = slope_deg(g, x, y, vertical_scale);
            buckets[((s / 5.0) as usize).min(9)] += 1;
        }
    }
    let slope_histogram = buckets
        .iter()
        .enumerate()
        .map(|(i, &c)| SlopeBucket {
            from_deg: i as u32 * 5,
            to_deg: if i == 9 { 90 } else { (i as u32 + 1) * 5 },
            fraction: c as f64 / n,
        })
        .collect();
    TerrainStats {
        width: g.w,
        height: g.h,
        seed: p.seed,
        min: lo,
        max: hi,
        mean: sum / n,
        water_coverage: water as f64 / n,
        slope_histogram,
        sediment_moved: moved,
    }
}

/// Full pipeline: noise → hydraulic erosion → thermal erosion → normalise.
pub fn generate(p: &TerrainParams) -> (Grid<f64>, f64) {
    let mut g = base_heightmap(p);
    let moved = hydraulic_erosion(&mut g, p.droplets, p.seed);
    thermal_erosion(&mut g, p.thermal_iters, p.talus);
    normalize(&mut g.data);
    (g, moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> TerrainParams {
        TerrainParams {
            width: 48,
            height: 40,
            droplets: 500,
            thermal_iters: 3,
            scale: 20.0,
            ..Default::default()
        }
    }

    #[test]
    fn deterministic_for_seed() {
        let (a, _) = generate(&small());
        let (b, _) = generate(&small());
        assert_eq!(a, b);
        let (c, _) = generate(&TerrainParams { seed: 9, ..small() });
        assert_ne!(a, c);
    }

    #[test]
    fn normalised_range() {
        let (g, _) = generate(&small());
        let lo = g.data.iter().cloned().fold(f64::MAX, f64::min);
        let hi = g.data.iter().cloned().fold(f64::MIN, f64::max);
        assert!(lo.abs() < 1e-9 && (hi - 1.0).abs() < 1e-9);
    }

    #[test]
    fn thermal_reduces_max_slope() {
        let mut g = Grid::new(9, 9, 0.0);
        g.set(4, 4, 1.0);
        let before = slope_deg(&g, 3, 4, 10.0);
        thermal_erosion(&mut g, 20, 0.01);
        assert!(slope_deg(&g, 3, 4, 10.0) < before);
        let total: f64 = g.data.iter().sum();
        assert!((total - 1.0).abs() < 1e-9, "mass conserved");
    }

    #[test]
    fn hydraulic_moves_sediment() {
        let p = small();
        let mut g = base_heightmap(&p);
        let moved = hydraulic_erosion(&mut g, 300, 3);
        assert!(moved > 0.0);
    }
}
