//! `gfx-sdf`: converts a glyph / icon mask into a signed distance field using
//! the exact separable Euclidean distance transform (Felzenszwalb &
//! Huttenlocher) or 8SSEDT, with spread and output-size control, and flags
//! shapes too close to the border (where the field would be clipped).

use crate::common::{luma, GfxError, ImageF, Result};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Exact,
    #[value(name = "8ssedt")]
    #[serde(rename = "8ssedt")]
    Ssedt,
}

const INF: f64 = 1e20;

/// Reusable scratch buffers for the 1-D transform.
struct Scratch {
    f: Vec<f64>,
    d: Vec<f64>,
    v: Vec<usize>,
    z: Vec<f64>,
}

impl Scratch {
    fn new(n: usize) -> Self {
        Scratch {
            f: vec![0.0; n],
            d: vec![0.0; n],
            v: vec![0; n],
            z: vec![0.0; n + 1],
        }
    }
}

/// 1-D squared distance transform of sampled function `s.f[..n]` into `s.d`.
fn edt_1d(s: &mut Scratch, n: usize) {
    let f = &s.f[..n];
    let d = &mut s.d[..n];
    let v = &mut s.v[..n];
    let z = &mut s.z[..n + 1];
    let mut k = 0usize;
    v[0] = 0;
    z[0] = -INF;
    z[1] = INF;
    for q in 1..n {
        let fq = f[q] + (q * q) as f64;
        loop {
            let p = v[k];
            let sx = (fq - (f[p] + (p * p) as f64)) / (2.0 * q as f64 - 2.0 * p as f64);
            if sx <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if sx <= z[k] {
                // k == 0: replace the first parabola.
                v[0] = q;
                z[0] = -INF;
                z[1] = INF;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = sx;
            z[k + 1] = INF;
            break;
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        let dq = q as f64 - p as f64;
        *out = dq * dq + f[p];
    }
}

/// In-place 2-D squared EDT: `grid` holds 0 at features, INF elsewhere.
pub fn edt_2d(grid: &mut [f64], w: usize, h: usize) {
    let mut s = Scratch::new(w.max(h));
    edt_columns(grid, w, h, &mut s);
    for y in 0..h {
        s.f[..w].copy_from_slice(&grid[y * w..(y + 1) * w]);
        edt_1d(&mut s, w);
        grid[y * w..(y + 1) * w].copy_from_slice(&s.d[..w]);
    }
}

/// Column pass of [`edt_2d`]: the 1-D transform of every column.
///
/// When the input is binary (only 0 and INF), a column with at least one
/// feature transforms to the exact squared distance to its nearest feature
/// (the INF parabolas' intersections lie ~1e16 texels away, so the lower
/// envelope never selects them inside the column); that is computed for all
/// columns at once with two row-wise sweeps. A featureless column always
/// yields the same values, computed once with [`edt_1d`]. Any other input
/// runs [`edt_1d`] per column.
fn edt_columns(grid: &mut [f64], w: usize, h: usize, s: &mut Scratch) {
    let binary = grid.iter().all(|&v| v == 0.0 || v == INF);
    // Exact integer squares fit easily in f64 below this size.
    if !binary || h >= 1 << 26 {
        for x in 0..w {
            for y in 0..h {
                s.f[y] = grid[y * w + x];
            }
            edt_1d(s, h);
            for y in 0..h {
                grid[y * w + x] = s.d[y];
            }
        }
        return;
    }
    // Squared EDT of a featureless column.
    s.f[..h].fill(INF);
    edt_1d(s, h);
    let empty = s.d[..h].to_vec();
    // Downward sweep: distance to the nearest feature at or above (u32::MAX
    // = none); upward sweep combines with the nearest feature below.
    const NONE: u32 = u32::MAX;
    let mut above = vec![NONE; w];
    let mut dist = vec![NONE; w * h];
    for y in 0..h {
        let row = &grid[y * w..(y + 1) * w];
        let out = &mut dist[y * w..(y + 1) * w];
        for ((a, &g), o) in above.iter_mut().zip(row).zip(out) {
            if g == 0.0 {
                *a = 0;
            } else if *a != NONE {
                *a += 1;
            }
            *o = *a;
        }
    }
    let mut below = vec![NONE; w];
    for y in (0..h).rev() {
        let row = &mut grid[y * w..(y + 1) * w];
        let up = &dist[y * w..(y + 1) * w];
        for ((b, g), &u) in below.iter_mut().zip(row.iter_mut()).zip(up) {
            if *g == 0.0 {
                *b = 0;
            } else if *b != NONE {
                *b += 1;
            }
            let m = (*b).min(u);
            *g = if m == NONE {
                empty[y]
            } else {
                let m = m as f64;
                m * m
            };
        }
    }
}

/// 8SSEDT: two-pass sweep of nearest-feature offsets. Returns squared distances.
pub fn ssedt(feature: &[bool], w: usize, h: usize) -> Vec<f64> {
    const FAR: (i32, i32) = (9999, 9999);
    let mut g: Vec<(i32, i32)> = feature
        .iter()
        .map(|&f| if f { (0, 0) } else { FAR })
        .collect();
    let d2 = |o: (i32, i32)| o.0 as i64 * o.0 as i64 + o.1 as i64 * o.1 as i64;
    let compare = |g: &mut Vec<(i32, i32)>, x: usize, y: usize, ox: i32, oy: i32| {
        let (nx, ny) = (x as i32 + ox, y as i32 + oy);
        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
            return;
        }
        let o = g[ny as usize * w + nx as usize];
        let cand = (o.0 + ox, o.1 + oy);
        if d2(cand) < d2(g[y * w + x]) {
            g[y * w + x] = cand;
        }
    };
    for y in 0..h {
        for x in 0..w {
            compare(&mut g, x, y, -1, 0);
            compare(&mut g, x, y, 0, -1);
            compare(&mut g, x, y, -1, -1);
            compare(&mut g, x, y, 1, -1);
        }
        for x in (0..w).rev() {
            compare(&mut g, x, y, 1, 0);
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            compare(&mut g, x, y, 1, 0);
            compare(&mut g, x, y, 0, 1);
            compare(&mut g, x, y, -1, 1);
            compare(&mut g, x, y, 1, 1);
        }
        for x in 0..w {
            compare(&mut g, x, y, -1, 0);
        }
    }
    g.into_iter()
        .map(|o| if o == FAR { INF } else { d2(o) as f64 })
        .collect()
}

/// Signed distance (pixels; negative inside) for a binary mask.
pub fn signed_distance(inside: &[bool], w: usize, h: usize, method: Method) -> Vec<f64> {
    let outside: Vec<bool> = inside.iter().map(|b| !b).collect();
    let (to_inside, to_outside) = match method {
        Method::Exact => {
            let mut a: Vec<f64> = inside.iter().map(|&b| if b { 0.0 } else { INF }).collect();
            let mut b: Vec<f64> = outside.iter().map(|&b| if b { 0.0 } else { INF }).collect();
            edt_2d(&mut a, w, h);
            edt_2d(&mut b, w, h);
            (a, b)
        }
        Method::Ssedt => (ssedt(inside, w, h), ssedt(&outside, w, h)),
    };
    inside
        .iter()
        .enumerate()
        .map(|(i, &ins)| {
            if ins {
                -(to_outside[i].min(INF).sqrt() - 0.5)
            } else {
                to_inside[i].min(INF).sqrt() - 0.5
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct SdfOptions {
    pub method: Method,
    pub spread: f64,
    pub out_width: Option<u32>,
    pub threshold: f32,
    pub use_luma: bool,
    pub invert: bool,
}

#[derive(Debug, Serialize)]
pub struct SdfReport {
    pub input: (u32, u32),
    pub output: (u32, u32),
    pub inside_fraction: f64,
    pub max_inside_distance: f64,
    pub border_margin: f64,
    pub clipped: bool,
}

/// Build the SDF image (distance encoded in all channels, 0.5 at the edge).
pub fn build(img: &ImageF, opt: &SdfOptions) -> Result<(ImageF, SdfReport)> {
    if opt.spread <= 0.0 {
        return Err(GfxError::invalid("spread must be > 0"));
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let inside: Vec<bool> = img
        .px
        .iter()
        .map(|p| {
            let v = if opt.use_luma {
                luma(p[0], p[1], p[2])
            } else {
                p[3]
            };
            (v > opt.threshold) != opt.invert
        })
        .collect();
    let n_in = inside.iter().filter(|&&b| b).count();
    if n_in == 0 || n_in == inside.len() {
        return Err(GfxError::invalid(
            "mask is empty or full; no edge to measure",
        ));
    }
    let sd = signed_distance(&inside, w, h, opt.method);
    // Distance from the shape to the image border (smallest margin).
    let mut margin = f64::MAX;
    for y in 0..h {
        for x in 0..w {
            if inside[y * w + x] {
                let m = x.min(y).min(w - 1 - x).min(h - 1 - y) as f64;
                margin = margin.min(m);
            }
        }
    }
    let ow = opt.out_width.unwrap_or(img.width).clamp(1, img.width);
    let factor = img.width as f64 / ow as f64;
    let oh = ((img.height as f64 / factor).round() as u32).max(1);
    let mut out = ImageF::new(ow, oh);
    for oy in 0..oh {
        for ox in 0..ow {
            let x0 = (ox as f64 * factor) as usize;
            let x1 = (((ox + 1) as f64 * factor) as usize).clamp(x0 + 1, w);
            let y0 = ((oy as f64 * factor) as usize).min(h - 1);
            let y1 = (((oy + 1) as f64 * factor) as usize).clamp(y0 + 1, h);
            let mut acc = 0.0;
            for y in y0..y1 {
                for x in x0..x1 {
                    acc += sd[y * w + x];
                }
            }
            let d = acc / ((x1 - x0) * (y1 - y0)) as f64;
            let v = (0.5 - d / (2.0 * opt.spread)).clamp(0.0, 1.0) as f32;
            out.set(ox, oy, [v, v, v, 1.0]);
        }
    }
    let max_in = sd.iter().cloned().fold(0.0f64, |a, b| a.max(-b));
    let rep = SdfReport {
        input: (img.width, img.height),
        output: (ow, oh),
        inside_fraction: n_in as f64 / inside.len() as f64,
        max_inside_distance: max_in,
        border_margin: margin,
        clipped: margin < opt.spread,
    };
    Ok((out, rep))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(n: usize, r: f64) -> Vec<bool> {
        let c = n as f64 / 2.0;
        (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f64 + 0.5 - c, (i / n) as f64 + 0.5 - c);
                (x * x + y * y).sqrt() < r
            })
            .collect()
    }

    #[test]
    fn exact_edt_matches_brute_force() {
        let (w, h) = (13, 9);
        let feats = [(2usize, 3usize), (10, 7), (6, 0)];
        let mut g = vec![INF; w * h];
        for &(x, y) in &feats {
            g[y * w + x] = 0.0;
        }
        edt_2d(&mut g, w, h);
        for y in 0..h {
            for x in 0..w {
                let bf = feats
                    .iter()
                    .map(|&(fx, fy)| {
                        (x as f64 - fx as f64).powi(2) + (y as f64 - fy as f64).powi(2)
                    })
                    .fold(INF, f64::min);
                assert_eq!(g[y * w + x], bf, "at {x},{y}");
            }
        }
    }

    #[test]
    fn disk_distance_and_methods_agree() {
        let n = 64;
        let m = disk(n, 20.0);
        let e = signed_distance(&m, n, n, Method::Exact);
        let s = signed_distance(&m, n, n, Method::Ssedt);
        // Centre is ~20 px inside; corner is ~(32√2 - 20) outside.
        let c = e[32 * n + 32];
        assert!((c + 19.5).abs() < 1.5, "{c}");
        let corner = e[0];
        assert!(
            (corner - (31.5 * 2f64.sqrt() - 20.0)).abs() < 1.5,
            "{corner}"
        );
        let max_diff = e
            .iter()
            .zip(&s)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(max_diff < 1.0, "{max_diff}");
    }

    #[test]
    fn build_detects_clipping() {
        let n = 32;
        let mut img = ImageF::new(n, n);
        for (i, p) in disk(n as usize, 14.0).iter().enumerate() {
            img.px[i] = [1.0, 1.0, 1.0, if *p { 1.0 } else { 0.0 }];
        }
        let opt = SdfOptions {
            method: Method::Exact,
            spread: 4.0,
            out_width: Some(16),
            threshold: 0.5,
            use_luma: false,
            invert: false,
        };
        let (out, rep) = build(&img, &opt).unwrap();
        assert_eq!((out.width, out.height), (16, 16));
        assert!(out.get(8, 8)[0] > 0.9 && out.get(0, 0)[0] < 0.1);
        assert!(rep.clipped);
        let wide = SdfOptions { spread: 1.0, ..opt };
        assert!(!build(&img, &wide).unwrap().1.clipped);
    }
}
