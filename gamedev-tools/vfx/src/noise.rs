//! Hash-based lattice noise: value, Perlin, Worley, fBm (2D, optionally
//! periodic for seamless tiling), 3D gradient noise with analytic derivatives
//! (used for curl noise), and 1D gradient noise (used for camera shake).
//!
//! Everything is a pure function of coordinates + seed: no tables, no
//! allocation, safe to call from parallel loops.

use serde::{Deserialize, Serialize};

/// Integer lattice hash (avalanching multiply/xor-shift mix).
#[inline]
pub fn hash(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    let mut h = seed.wrapping_mul(0x9E37_79B1)
        ^ (x as u32).wrapping_mul(0x85EB_CA77)
        ^ (y as u32).wrapping_mul(0xC2B2_AE3D)
        ^ (z as u32).wrapping_mul(0x27D4_EB2F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h
}

#[inline]
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

#[inline]
fn wrap(i: i32, period: i32) -> i32 {
    if period > 0 {
        i.rem_euclid(period)
    } else {
        i
    }
}

/// `[wrap(i - 1), wrap(i), wrap(i + 1)]` with one division instead of three
/// (the neighbours are derived by stepping around the period).
#[inline]
fn wrap3(i: i32, period: i32) -> [i32; 3] {
    if period > 0 && i > i32::MIN && i < i32::MAX {
        let w = i.rem_euclid(period);
        let lo = if w == 0 { period - 1 } else { w - 1 };
        let hi = if w + 1 == period { 0 } else { w + 1 };
        [lo, w, hi]
    } else {
        [
            wrap(i.wrapping_sub(1), period),
            wrap(i, period),
            wrap(i.wrapping_add(1), period),
        ]
    }
}

/// Quintic fade `6t^5 - 15t^4 + 10t^3`.
#[inline]
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Derivative of [`fade`].
#[inline]
fn dfade(t: f32) -> f32 {
    30.0 * t * t * (t * (t - 2.0) + 1.0)
}

/// Base noise flavours for 2D texture generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum NoiseKind {
    /// Bilinear-faded random lattice values.
    Value,
    /// Classic gradient noise.
    Perlin,
    /// Cellular F1 distance.
    Worley,
    /// Inverted Worley (bright cells, dark borders).
    Cells,
}

/// 2D value noise in `[0,1]`. `period > 0` makes it tile every `period` cells.
#[inline]
pub fn value2(x: f32, y: f32, seed: u32, period: i32) -> f32 {
    let (xf, yf) = (x.floor(), y.floor());
    let (ix, iy) = (xf as i32, yf as i32);
    let (fx, fy) = (fade(x - xf), fade(y - yf));
    let [_, x0, x1] = wrap3(ix, period);
    let [_, y0, y1] = wrap3(iy, period);
    let v00 = unit(hash(x0, y0, 0, seed));
    let v10 = unit(hash(x1, y0, 0, seed));
    let v01 = unit(hash(x0, y1, 0, seed));
    let v11 = unit(hash(x1, y1, 0, seed));
    let a = v00 + (v10 - v00) * fx;
    let b = v01 + (v11 - v01) * fx;
    a + (b - a) * fy
}

const DIAG: f32 = std::f32::consts::FRAC_1_SQRT_2;
const GRAD2: [(f32, f32); 8] = [
    (1.0, 0.0),
    (DIAG, DIAG),
    (0.0, 1.0),
    (-DIAG, DIAG),
    (-1.0, 0.0),
    (-DIAG, -DIAG),
    (0.0, -1.0),
    (DIAG, -DIAG),
];

#[inline]
fn grad_dot2(h: u32, dx: f32, dy: f32) -> f32 {
    let (gx, gy) = GRAD2[(h & 7) as usize];
    gx * dx + gy * dy
}

/// 2D Perlin gradient noise mapped to `[0,1]`.
#[inline]
pub fn perlin2(x: f32, y: f32, seed: u32, period: i32) -> f32 {
    let (xf, yf) = (x.floor(), y.floor());
    let (ix, iy) = (xf as i32, yf as i32);
    let (dx, dy) = (x - xf, y - yf);
    let [_, x0, x1] = wrap3(ix, period);
    let [_, y0, y1] = wrap3(iy, period);
    let n00 = grad_dot2(hash(x0, y0, 0, seed), dx, dy);
    let n10 = grad_dot2(hash(x1, y0, 0, seed), dx - 1.0, dy);
    let n01 = grad_dot2(hash(x0, y1, 0, seed), dx, dy - 1.0);
    let n11 = grad_dot2(hash(x1, y1, 0, seed), dx - 1.0, dy - 1.0);
    let (u, v) = (fade(dx), fade(dy));
    let a = n00 + (n10 - n00) * u;
    let b = n01 + (n11 - n01) * u;
    // Max magnitude of 2D Perlin with unit gradients is sqrt(0.5).
    ((a + (b - a) * v) * std::f32::consts::SQRT_2 * 0.5 + 0.5).clamp(0.0, 1.0)
}

/// 2D Worley (cellular) F1 distance in `[0,1]`, one feature point per cell.
#[inline]
pub fn worley2(x: f32, y: f32, seed: u32, period: i32) -> f32 {
    let (xf, yf) = (x.floor(), y.floor());
    let (ix, iy) = (xf as i32, yf as i32);
    let mut best = f32::MAX;
    let (wxs, wys) = (wrap3(ix, period), wrap3(iy, period));
    for (oy, &wy) in (-1..=1).zip(&wys) {
        for (ox, &wx) in (-1..=1).zip(&wxs) {
            let (cx, cy) = (ix + ox, iy + oy);
            let px = cx as f32 + unit(hash(wx, wy, 1, seed));
            let py = cy as f32 + unit(hash(wx, wy, 2, seed));
            let d = (px - x) * (px - x) + (py - y) * (py - y);
            best = best.min(d);
        }
    }
    best.sqrt().min(1.0)
}

/// Sample a base noise kind in `[0,1]`.
#[inline]
pub fn sample2(kind: NoiseKind, x: f32, y: f32, seed: u32, period: i32) -> f32 {
    match kind {
        NoiseKind::Value => value2(x, y, seed, period),
        NoiseKind::Perlin => perlin2(x, y, seed, period),
        NoiseKind::Worley => worley2(x, y, seed, period),
        NoiseKind::Cells => 1.0 - worley2(x, y, seed, period),
    }
}

/// Fractal Brownian motion over a base noise, normalised to `[0,1]`.
///
/// Lacunarity is fixed at 2 so a periodic base stays periodic: the period
/// doubles each octave along with the frequency.
#[inline]
pub fn fbm2(
    kind: NoiseKind,
    x: f32,
    y: f32,
    seed: u32,
    period: i32,
    octaves: u32,
    gain: f32,
) -> f32 {
    let (mut sum, mut norm, mut amp, mut freq, mut per) = (0.0, 0.0, 1.0, 1.0, period);
    for o in 0..octaves.max(1) {
        sum += amp * sample2(kind, x * freq, y * freq, seed.wrapping_add(o * 1013), per);
        norm += amp;
        amp *= gain;
        freq *= 2.0;
        per = per.saturating_mul(2);
    }
    sum / norm
}

const GRAD3: [[f32; 3]; 16] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0],
    [0.0, -1.0, -1.0],
];

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `K` independent 3D gradient noises sharing one lattice traversal: noise
/// `k` takes its corner gradients from hash bits `4k..4k+4`. Returns
/// `(value, d/dx,y,z)` per noise. One set of 8 corner hashes and fade
/// weights serves all `K` fields, which is what makes curl noise cheap.
#[inline]
fn gnoise3_multi<const K: usize>(p: [f32; 3], seed: u32) -> [(f32, [f32; 3]); K] {
    let i = [p[0].floor(), p[1].floor(), p[2].floor()];
    let f = [p[0] - i[0], p[1] - i[1], p[2] - i[2]];
    let (ix, iy, iz) = (i[0] as i32, i[1] as i32, i[2] as i32);
    let u = [fade(f[0]), fade(f[1]), fade(f[2])];
    let du = [dfade(f[0]), dfade(f[1]), dfade(f[2])];
    let hs = [
        hash(ix, iy, iz, seed),
        hash(ix + 1, iy, iz, seed),
        hash(ix, iy + 1, iz, seed),
        hash(ix + 1, iy + 1, iz, seed),
        hash(ix, iy, iz + 1, seed),
        hash(ix + 1, iy, iz + 1, seed),
        hash(ix, iy + 1, iz + 1, seed),
        hash(ix + 1, iy + 1, iz + 1, seed),
    ];
    let offs: [[f32; 3]; 8] = [
        f,
        [f[0] - 1.0, f[1], f[2]],
        [f[0], f[1] - 1.0, f[2]],
        [f[0] - 1.0, f[1] - 1.0, f[2]],
        [f[0], f[1], f[2] - 1.0],
        [f[0] - 1.0, f[1], f[2] - 1.0],
        [f[0], f[1] - 1.0, f[2] - 1.0],
        [f[0] - 1.0, f[1] - 1.0, f[2] - 1.0],
    ];
    std::array::from_fn(|k| {
        let g: [[f32; 3]; 8] = std::array::from_fn(|c| GRAD3[((hs[c] >> (4 * k)) & 15) as usize]);
        let v: [f32; 8] = std::array::from_fn(|c| dot3(g[c], offs[c]));
        let [va, vb, vc, vd, ve, vf, vg, vh] = v;
        let [ga, gb, gc, gd, ge, gf, gg, gh] = g;
        let (k1, k2, k3) = (vb - va, vc - va, ve - va);
        let (k4, k5, k6) = (va - vb - vc + vd, va - vc - ve + vg, va - vb - ve + vf);
        let k7 = -va + vb + vc - vd + ve - vf - vg + vh;
        let value = va
            + u[0] * k1
            + u[1] * k2
            + u[2] * k3
            + u[0] * u[1] * k4
            + u[1] * u[2] * k5
            + u[2] * u[0] * k6
            + u[0] * u[1] * u[2] * k7;
        let mut d: [f32; 3] = std::array::from_fn(|c| {
            ga[c]
                + u[0] * (gb[c] - ga[c])
                + u[1] * (gc[c] - ga[c])
                + u[2] * (ge[c] - ga[c])
                + u[0] * u[1] * (ga[c] - gb[c] - gc[c] + gd[c])
                + u[1] * u[2] * (ga[c] - gc[c] - ge[c] + gg[c])
                + u[2] * u[0] * (ga[c] - gb[c] - ge[c] + gf[c])
                + u[0]
                    * u[1]
                    * u[2]
                    * (-ga[c] + gb[c] + gc[c] - gd[c] + ge[c] - gf[c] - gg[c] + gh[c])
        });
        d[0] += du[0] * (k1 + u[1] * k4 + u[2] * k6 + u[1] * u[2] * k7);
        d[1] += du[1] * (k2 + u[2] * k5 + u[0] * k4 + u[2] * u[0] * k7);
        d[2] += du[2] * (k3 + u[0] * k6 + u[1] * k5 + u[0] * u[1] * k7);
        (value, d)
    })
}

/// 3D gradient noise with analytic gradient: returns `(value, d/dx,y,z)`.
#[inline]
pub fn gnoise3_d(p: [f32; 3], seed: u32) -> (f32, [f32; 3]) {
    gnoise3_multi::<1>(p, seed)[0]
}

/// Divergence-free curl noise: curl of a 3-component gradient-noise
/// potential, all three components evaluated in one lattice pass.
#[inline]
pub fn curl3(p: [f32; 3], seed: u32) -> [f32; 3] {
    let [(_, d1), (_, d2), (_, d3)] = gnoise3_multi::<3>(p, seed);
    [d3[1] - d2[2], d1[2] - d3[0], d2[0] - d1[1]]
}

/// 1D gradient noise in roughly `[-1,1]`, smooth (C2) and zero at integers.
#[inline]
pub fn gnoise1(x: f32, seed: u32) -> f32 {
    let xf = x.floor();
    let i = xf as i32;
    let f = x - xf;
    let g0 = unit(hash(i, 0, 7, seed)) * 2.0 - 1.0;
    let g1 = unit(hash(i + 1, 0, 7, seed)) * 2.0 - 1.0;
    let u = fade(f);
    let a = g0 * f;
    let b = g1 * (f - 1.0);
    2.0 * (a + (b - a) * u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap3_matches_wrap() {
        for p in [-3, 0, 1, 2, 3, 7, 64] {
            for i in (-200..200).chain([i32::MIN, i32::MIN + 1, i32::MAX - 1, i32::MAX]) {
                let want = [
                    wrap(i.wrapping_sub(1), p),
                    wrap(i, p),
                    wrap(i.wrapping_add(1), p),
                ];
                assert_eq!(wrap3(i, p), want, "i={i} p={p}");
            }
        }
    }

    #[test]
    fn periodic_noise_tiles() {
        for kind in [NoiseKind::Value, NoiseKind::Perlin, NoiseKind::Worley] {
            for k in 0..50 {
                let y = k as f32 * 0.137;
                let a = sample2(kind, 0.3, y, 9, 4);
                let b = sample2(kind, 4.3, y, 9, 4);
                assert!((a - b).abs() < 1e-5, "{kind:?} not periodic");
            }
        }
        let a = fbm2(NoiseKind::Perlin, 0.25, 0.5, 3, 4, 4, 0.5);
        let b = fbm2(NoiseKind::Perlin, 4.25, 0.5, 3, 4, 4, 0.5);
        assert!((a - b).abs() < 1e-5);
    }

    #[test]
    fn analytic_gradient_matches_finite_difference() {
        let h = 1e-3;
        for k in 0..20 {
            let p = [
                k as f32 * 0.37 + 0.11,
                k as f32 * 0.21 - 1.3,
                2.7 - k as f32 * 0.13,
            ];
            let (_, d) = gnoise3_d(p, 5);
            for c in 0..3 {
                let mut a = p;
                let mut b = p;
                a[c] += h;
                b[c] -= h;
                let fd = (gnoise3_d(a, 5).0 - gnoise3_d(b, 5).0) / (2.0 * h);
                assert!((fd - d[c]).abs() < 2e-2, "axis {c}: fd {fd} vs {}", d[c]);
            }
        }
    }

    #[test]
    fn curl_is_divergence_free() {
        let h = 1e-2;
        for k in 0..10 {
            let p = [k as f32 * 0.41 + 0.2, 0.7 - k as f32 * 0.3, k as f32 * 0.17];
            let mut div = 0.0;
            for c in 0..3 {
                let mut a = p;
                let mut b = p;
                a[c] += h;
                b[c] -= h;
                div += (curl3(a, 1)[c] - curl3(b, 1)[c]) / (2.0 * h);
            }
            assert!(div.abs() < 0.05, "divergence {div}");
        }
    }

    #[test]
    fn shared_lattice_fields_are_independent() {
        let mut differ = 0;
        for k in 0..16 {
            let p = [
                k as f32 * 0.53 - 2.0,
                1.1 + k as f32 * 0.29,
                k as f32 * -0.37,
            ];
            let [a, b, c] = gnoise3_multi::<3>(p, 4);
            assert_eq!(a, gnoise3_d(p, 4));
            differ += (a.1 != b.1 && b.1 != c.1) as u32;
        }
        assert!(differ >= 14, "only {differ} of 16 samples differ");
    }

    #[test]
    fn ranges_hold() {
        for k in 0..2000 {
            let x = k as f32 * 0.0731;
            let y = k as f32 * 0.0457;
            for kind in [
                NoiseKind::Value,
                NoiseKind::Perlin,
                NoiseKind::Worley,
                NoiseKind::Cells,
            ] {
                let v = sample2(kind, x, y, 2, 0);
                assert!((0.0..=1.0).contains(&v));
            }
            assert!(gnoise1(x, 3).abs() <= 1.0);
        }
        assert!(gnoise1(5.0, 3).abs() < 1e-6);
    }
}
