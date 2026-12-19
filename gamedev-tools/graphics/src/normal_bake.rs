//! `gfx-normal-bake`: converts a heightmap into a tangent-space normal map
//! (Sobel / Scharr / central-difference gradients, strength, wrap modes,
//! OpenGL or DirectX green convention) and validates existing normal maps.

use crate::common::{luma, GfxError, ImageF, Result};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Wrap {
    Clamp,
    Repeat,
    Mirror,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kernel {
    Sobel,
    Scharr,
    Central,
}

fn wrap_coord(i: i64, n: i64, mode: Wrap) -> usize {
    let r = match mode {
        Wrap::Clamp => i.clamp(0, n - 1),
        Wrap::Repeat => i.rem_euclid(n),
        Wrap::Mirror => {
            if n == 1 {
                0
            } else {
                let p = 2 * n;
                let m = i.rem_euclid(p);
                if m < n {
                    m
                } else {
                    p - 1 - m
                }
            }
        }
    };
    r as usize
}

/// Heightfield sampled as a single channel.
pub struct Height {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

impl Height {
    pub fn from_image(img: &ImageF, channel: Option<usize>) -> Self {
        let v = img
            .px
            .iter()
            .map(|p| match channel {
                Some(c) => p[c.min(3)],
                None => luma(p[0], p[1], p[2]),
            })
            .collect();
        Height {
            w: img.width as usize,
            h: img.height as usize,
            v,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BakeOptions {
    pub strength: f32,
    pub kernel: Kernel,
    pub wrap: Wrap,
    pub directx: bool,
    pub invert: bool,
}

#[derive(Debug, Serialize, Default)]
pub struct BakeStats {
    pub width: usize,
    pub height: usize,
    pub mean_slope_deg: f64,
    pub max_slope_deg: f64,
    pub flat_fraction: f64,
}

/// Angle (degrees) between a unit normal with z component `z` and +Z.
fn slope_deg(z: f32) -> f64 {
    (z as f64).clamp(-1.0, 1.0).acos().to_degrees()
}

/// Bake a tangent-space normal map. Returns the encoded image and stats.
pub fn bake(h: &Height, opt: &BakeOptions) -> Result<(ImageF, BakeStats)> {
    if h.w == 0 || h.h == 0 {
        return Err(GfxError::invalid("empty heightmap"));
    }
    // (weights for the centre row/col, side rows/cols, normaliser)
    let (wc, ws, norm) = match opt.kernel {
        Kernel::Sobel => (2.0, 1.0, 8.0),
        Kernel::Scharr => (10.0, 3.0, 32.0),
        Kernel::Central => (1.0, 0.0, 2.0),
    };
    let sign = if opt.invert { -1.0 } else { 1.0 };
    let mut out = ImageF::new(h.w as u32, h.h as u32);
    let mut stats = BakeStats {
        width: h.w,
        height: h.h,
        ..Default::default()
    };
    let mut flat = 0usize;
    // Wrapped neighbour indices, precomputed once per column / row.
    let (w, hh) = (h.w as i64, h.h as i64);
    let cols: Vec<[usize; 3]> = (0..w)
        .map(|x| [-1, 0, 1].map(|d| wrap_coord(x + d, w, opt.wrap)))
        .collect();
    let rows: Vec<[usize; 3]> = (0..hh)
        .map(|y| [-1, 0, 1].map(|d| wrap_coord(y + d, hh, opt.wrap) * h.w))
        .collect();
    // Slope (acos) memoised by the bits of the normal's z: a hit returns the
    // value computed for the identical input.
    let mut slope_cache = vec![(0u32, slope_deg(0.0)); 1 << 12];
    for (y, row) in rows.iter().enumerate() {
        let [rm, r0, rp] = row.map(|r| &h.v[r..r + h.w]);
        let out_row = &mut out.px[y * h.w..(y + 1) * h.w];
        for (o, &[xm, x0, xp]) in out_row.iter_mut().zip(&cols) {
            let gx = (wc * (r0[xp] - r0[xm]) + ws * (rm[xp] - rm[xm] + rp[xp] - rp[xm])) / norm;
            let gy = (wc * (rp[x0] - rm[x0]) + ws * (rp[xm] - rm[xm] + rp[xp] - rm[xp])) / norm;
            // Image y grows downward; tangent-space +Y is up (OpenGL).
            let nx = -gx * opt.strength * sign;
            let mut ny = gy * opt.strength * sign;
            if opt.directx {
                ny = -ny;
            }
            let len = (nx * nx + ny * ny + 1.0).sqrt();
            let n = [nx / len, ny / len, 1.0 / len];
            let b = n[2].to_bits();
            let slot = &mut slope_cache[(b.wrapping_mul(0x9E37_79B1) >> 20) as usize];
            if slot.0 != b {
                *slot = (b, slope_deg(n[2]));
            }
            let slope = slot.1;
            stats.mean_slope_deg += slope;
            stats.max_slope_deg = stats.max_slope_deg.max(slope);
            if slope < 0.5 {
                flat += 1;
            }
            *o = [n[0] * 0.5 + 0.5, n[1] * 0.5 + 0.5, n[2] * 0.5 + 0.5, 1.0];
        }
    }
    let count = (h.w * h.h) as f64;
    stats.mean_slope_deg /= count;
    stats.flat_fraction = flat as f64 / count;
    Ok((out, stats))
}

#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub texels: usize,
    pub bad_length: usize,
    pub negative_z: usize,
    pub max_length_error: f64,
    pub mean_length: f64,
    pub first_bad: Option<(u32, u32)>,
    pub ok: bool,
}

/// Validate a normal map: decoded vectors must be unit length (within
/// `tolerance`) and point out of the surface (z > 0).
pub fn check(img: &ImageF, tolerance: f64, max_bad_fraction: f64) -> CheckReport {
    let mut r = CheckReport {
        texels: img.px.len(),
        bad_length: 0,
        negative_z: 0,
        max_length_error: 0.0,
        mean_length: 0.0,
        first_bad: None,
        ok: true,
    };
    for (i, p) in img.px.iter().enumerate() {
        let v = [p[0], p[1], p[2]].map(|c| c as f64 * 2.0 - 1.0);
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        r.mean_length += len;
        let err = (len - 1.0).abs();
        r.max_length_error = r.max_length_error.max(err);
        let bad_len = err > tolerance;
        let bad_z = v[2] <= 0.0;
        if bad_len {
            r.bad_length += 1;
        }
        if bad_z {
            r.negative_z += 1;
        }
        if (bad_len || bad_z) && r.first_bad.is_none() {
            r.first_bad = Some((
                (i % img.width as usize) as u32,
                (i / img.width as usize) as u32,
            ));
        }
    }
    r.mean_length /= r.texels.max(1) as f64;
    let bad = (r.bad_length + r.negative_z) as f64 / r.texels.max(1) as f64;
    r.ok = bad <= max_bad_fraction;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: usize, h: usize) -> Height {
        Height {
            w,
            h,
            v: (0..w * h).map(|i| (i % w) as f32 / w as f32).collect(),
        }
    }

    fn opts(wrap: Wrap) -> BakeOptions {
        BakeOptions {
            strength: 4.0,
            kernel: Kernel::Sobel,
            wrap,
            directx: false,
            invert: false,
        }
    }

    #[test]
    fn ramp_tilts_normal_against_slope() {
        let (img, stats) = bake(&ramp(16, 16), &opts(Wrap::Clamp)).unwrap();
        let p = img.get(8, 8);
        // Height increases with +x, so normal leans to -x.
        assert!(p[0] < 0.5);
        assert!((p[1] - 0.5).abs() < 1e-4);
        assert!(stats.mean_slope_deg > 5.0);
        assert!(check(&img, 0.02, 0.0).ok);
    }

    /// The original per-sample formulation, kept as the reference.
    fn bake_reference(h: &Height, opt: &BakeOptions) -> (Vec<[f32; 4]>, f64, f64, usize) {
        let (wc, ws, norm) = match opt.kernel {
            Kernel::Sobel => (2.0, 1.0, 8.0),
            Kernel::Scharr => (10.0, 3.0, 32.0),
            Kernel::Central => (1.0, 0.0, 2.0),
        };
        let sign = if opt.invert { -1.0 } else { 1.0 };
        let at = |x: i64, y: i64| {
            let xi = wrap_coord(x, h.w as i64, opt.wrap);
            let yi = wrap_coord(y, h.h as i64, opt.wrap);
            h.v[yi * h.w + xi]
        };
        let (mut out, mut mean, mut max, mut flat) = (Vec::new(), 0.0, 0.0f64, 0);
        for y in 0..h.h as i64 {
            for x in 0..h.w as i64 {
                let s = |dx: i64, dy: i64| at(x + dx, y + dy);
                let gx = (wc * (s(1, 0) - s(-1, 0))
                    + ws * (s(1, -1) - s(-1, -1) + s(1, 1) - s(-1, 1)))
                    / norm;
                let gy = (wc * (s(0, 1) - s(0, -1))
                    + ws * (s(-1, 1) - s(-1, -1) + s(1, 1) - s(1, -1)))
                    / norm;
                let nx = -gx * opt.strength * sign;
                let mut ny = gy * opt.strength * sign;
                if opt.directx {
                    ny = -ny;
                }
                let len = (nx * nx + ny * ny + 1.0).sqrt();
                let n = [nx / len, ny / len, 1.0 / len];
                let slope = (n[2] as f64).clamp(-1.0, 1.0).acos().to_degrees();
                mean += slope;
                max = max.max(slope);
                if slope < 0.5 {
                    flat += 1;
                }
                out.push([n[0] * 0.5 + 0.5, n[1] * 0.5 + 0.5, n[2] * 0.5 + 0.5, 1.0]);
            }
        }
        (out, mean, max, flat)
    }

    #[test]
    fn bake_matches_reference() {
        let mut rng = crate::common::Rng::new(8);
        for (w, hh) in [(1, 1), (1, 7), (9, 1), (2, 3), (23, 17)] {
            let h = Height {
                w,
                h: hh,
                v: (0..w * hh)
                    .map(|i| if i % 5 == 0 { 0.25 } else { rng.next_f32() })
                    .collect(),
            };
            for kernel in [Kernel::Sobel, Kernel::Scharr, Kernel::Central] {
                for wrap in [Wrap::Clamp, Wrap::Repeat, Wrap::Mirror] {
                    let opt = BakeOptions {
                        strength: 3.0,
                        kernel,
                        wrap,
                        directx: w % 2 == 0,
                        invert: hh % 2 == 0,
                    };
                    let (img, st) = bake(&h, &opt).unwrap();
                    let (px, mean, max, flat) = bake_reference(&h, &opt);
                    let bits =
                        |v: &[[f32; 4]]| v.iter().map(|p| p.map(f32::to_bits)).collect::<Vec<_>>();
                    assert_eq!(bits(&img.px), bits(&px));
                    let n = (w * hh) as f64;
                    assert_eq!(st.mean_slope_deg.to_bits(), (mean / n).to_bits());
                    assert_eq!(st.max_slope_deg.to_bits(), max.to_bits());
                    assert_eq!(st.flat_fraction.to_bits(), (flat as f64 / n).to_bits());
                }
            }
        }
    }

    #[test]
    fn wrap_modes() {
        assert_eq!(wrap_coord(-1, 4, Wrap::Clamp), 0);
        assert_eq!(wrap_coord(-1, 4, Wrap::Repeat), 3);
        assert_eq!(wrap_coord(-1, 4, Wrap::Mirror), 0);
        assert_eq!(wrap_coord(5, 4, Wrap::Mirror), 2);
        // A repeating ramp has a seam: the edge texel sees a huge drop.
        let (img, _) = bake(&ramp(16, 4), &opts(Wrap::Repeat)).unwrap();
        assert!(img.get(15, 1)[0] > 0.5);
    }

    #[test]
    fn check_flags_non_unit_vectors() {
        let mut img = ImageF::new(2, 1);
        img.px = vec![[0.5, 0.5, 1.0, 1.0], [0.5, 0.5, 0.6, 1.0]];
        let r = check(&img, 0.05, 0.0);
        assert!(!r.ok);
        assert_eq!(r.bad_length, 1);
        assert_eq!(r.first_bad, Some((1, 0)));
    }
}
