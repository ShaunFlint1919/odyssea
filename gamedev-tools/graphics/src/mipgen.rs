//! `gfx-mipgen`: builds a full mip chain from a PNG with sRGB-correct box or
//! Kaiser-windowed filtering, optional alpha-test coverage preservation, and
//! reports GPU memory for common block-compressed formats.

use crate::common::{GfxError, ImageF, Result};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    Box,
    Kaiser,
}

/// GPU texture format with its block footprint.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Format {
    pub name: &'static str,
    pub block_w: u32,
    pub block_h: u32,
    pub block_bytes: u32,
}

pub const FORMATS: [Format; 8] = [
    Format {
        name: "RGBA8",
        block_w: 1,
        block_h: 1,
        block_bytes: 4,
    },
    Format {
        name: "RGBA16F",
        block_w: 1,
        block_h: 1,
        block_bytes: 8,
    },
    Format {
        name: "BC1",
        block_w: 4,
        block_h: 4,
        block_bytes: 8,
    },
    Format {
        name: "BC3",
        block_w: 4,
        block_h: 4,
        block_bytes: 16,
    },
    Format {
        name: "BC7",
        block_w: 4,
        block_h: 4,
        block_bytes: 16,
    },
    Format {
        name: "ASTC4x4",
        block_w: 4,
        block_h: 4,
        block_bytes: 16,
    },
    Format {
        name: "ASTC6x6",
        block_w: 6,
        block_h: 6,
        block_bytes: 16,
    },
    Format {
        name: "ASTC8x8",
        block_w: 8,
        block_h: 8,
        block_bytes: 16,
    },
];

pub fn find_format(name: &str) -> Option<Format> {
    FORMATS
        .iter()
        .copied()
        .find(|f| f.name.eq_ignore_ascii_case(name))
}

/// Bytes for one surface of `w`×`h` in format `f`.
pub fn surface_bytes(f: &Format, w: u32, h: u32) -> u64 {
    w.div_ceil(f.block_w) as u64 * h.div_ceil(f.block_h) as u64 * f.block_bytes as u64
}

/// Bytes for a full mip chain starting at `w`×`h`.
pub fn chain_bytes(f: &Format, mut w: u32, mut h: u32, mips: bool) -> u64 {
    let mut total = surface_bytes(f, w, h);
    while mips && (w > 1 || h > 1) {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        total += surface_bytes(f, w, h);
    }
    total
}

pub fn mip_count(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x / 2.0;
    for k in 1..32 {
        term *= (half / k as f64) * (half / k as f64);
        sum += term;
    }
    sum
}

/// 1-D Kaiser-windowed sinc taps for a 2:1 downsample (`taps` per side).
fn kaiser_taps(taps: usize, alpha: f64) -> Vec<f32> {
    // Sample positions relative to the destination texel centre in source
    // texels: ±0.5, ±1.5, ...
    let n = taps * 2;
    let width = taps as f64;
    let mut w = Vec::with_capacity(n);
    for i in 0..n {
        let x = i as f64 - (n as f64 - 1.0) / 2.0;
        let t = x / 2.0; // destination-space distance (cutoff at half rate)
        let sinc = if t.abs() < 1e-9 {
            1.0
        } else {
            (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t)
        };
        let r = x / (width + 0.5);
        let win = if r.abs() >= 1.0 {
            0.0
        } else {
            bessel_i0(alpha * (1.0 - r * r).sqrt()) / bessel_i0(alpha)
        };
        w.push((sinc * win) as f32);
    }
    let s: f32 = w.iter().sum();
    w.iter().map(|v| v / s).collect()
}

/// Downsample one level. Input/output are linear premultiplied RGBA.
/// `tmp` is a reusable scratch buffer for the separable Kaiser pass.
fn downsample(src: &ImageF, filter: Filter, taps: &[f32], tmp: &mut Vec<[f32; 4]>) -> ImageF {
    let (sw, sh) = (src.width, src.height);
    let (dw, dh) = ((sw / 2).max(1), (sh / 2).max(1));
    let mut dst = ImageF::new(dw, dh);
    let (sw_, dw_) = (sw as usize, dw as usize);
    match filter {
        Filter::Box => {
            let xs: Vec<[usize; 2]> = (0..dw)
                .map(|x| {
                    [
                        (2 * x).min(sw - 1) as usize,
                        (2 * x + 1).min(sw - 1) as usize,
                    ]
                })
                .collect();
            for (y, out) in dst.px.chunks_exact_mut(dw_).enumerate() {
                let y = y as u32;
                let r0 = &src.px[(2 * y).min(sh - 1) as usize * sw_..][..sw_];
                let r1 = &src.px[(2 * y + 1).min(sh - 1) as usize * sw_..][..sw_];
                for (o, &[x0, x1]) in out.iter_mut().zip(&xs) {
                    let mut acc = [0.0f32; 4];
                    for p in [r0[x0], r0[x1], r1[x0], r1[x1]] {
                        for c in 0..4 {
                            acc[c] += p[c] * 0.25;
                        }
                    }
                    *o = acc;
                }
            }
        }
        Filter::Kaiser => {
            let half = (taps.len() / 2) as i64;
            // Clamped source indices of every tap, per destination column/row.
            let tap_idx = |d: u32, n: u32| -> Vec<usize> {
                let base = if n == 1 { 0 } else { 2 * d as i64 + 1 - half };
                (0..taps.len())
                    .map(|k| (base + k as i64).clamp(0, n as i64 - 1) as usize)
                    .collect()
            };
            let xs: Vec<usize> = (0..dw).flat_map(|x| tap_idx(x, sw)).collect();
            // Horizontal pass: sw×sh -> dw×sh into tmp.
            tmp.clear();
            tmp.resize(dw_ * sh as usize, [0.0; 4]);
            for (row, out) in src.px.chunks_exact(sw_).zip(tmp.chunks_exact_mut(dw_)) {
                for (o, ix) in out.iter_mut().zip(xs.chunks_exact(taps.len())) {
                    let mut acc = [0.0f32; 4];
                    for (&w, &sx) in taps.iter().zip(ix) {
                        let p = row[sx];
                        for c in 0..4 {
                            acc[c] += p[c] * w;
                        }
                    }
                    *o = acc;
                }
            }
            // Vertical pass, a whole row at a time; each texel still sums
            // its taps in order k = 0, 1, ...
            for (y, out) in dst.px.chunks_exact_mut(dw_).enumerate() {
                out.fill([0.0; 4]);
                for (&w, sy) in taps.iter().zip(tap_idx(y as u32, sh)) {
                    let r = &tmp[sy * dw_..(sy + 1) * dw_];
                    for (acc, p) in out.iter_mut().zip(r) {
                        for c in 0..4 {
                            acc[c] += p[c] * w;
                        }
                    }
                }
                for acc in out.iter_mut() {
                    for c in acc {
                        *c = c.max(0.0);
                    }
                }
            }
        }
    }
    dst
}

/// Fraction of texels whose alpha exceeds `cutoff`.
pub fn alpha_coverage(img: &ImageF, cutoff: f32) -> f32 {
    coverage(img, cutoff, 1.0)
}

/// Fraction of texels whose alpha exceeds `cutoff` after scaling by `s`.
fn coverage(img: &ImageF, cutoff: f32, s: f32) -> f32 {
    let n = img
        .px
        .iter()
        .filter(|p| (p[3] * s).min(1.0) > cutoff)
        .count();
    n as f32 / img.px.len().max(1) as f32
}

/// Scale alpha so alpha-test coverage at `cutoff` matches `target`
/// (binary search on the scale factor, as in Castaño's technique).
fn preserve_coverage(img: &mut ImageF, cutoff: f32, target: f32) {
    // The search only reads alpha: gather it once into a dense array so the
    // 24 counting passes stream through 4x less memory.
    let alpha: Vec<f32> = img.px.iter().map(|p| p[3]).collect();
    let cov = |s: f32| {
        let n = alpha.iter().filter(|&&a| (a * s).min(1.0) > cutoff).count();
        n as f32 / alpha.len().max(1) as f32
    };
    let (mut lo, mut hi) = (0.0f32, 4.0f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if cov(mid) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let s = 0.5 * (lo + hi);
    for p in &mut img.px {
        let a = (p[3] * s).min(1.0);
        // RGB is premultiplied: rescale consistently.
        if p[3] > 0.0 {
            let k = a / p[3];
            for c in p.iter_mut().take(3) {
                *c *= k;
            }
        }
        p[3] = a;
    }
}

#[derive(Debug, Clone)]
pub struct MipOptions {
    pub filter: Filter,
    pub srgb: bool,
    pub coverage_cutoff: Option<f32>,
    pub kaiser_taps: usize,
    pub kaiser_alpha: f64,
}

impl Default for MipOptions {
    fn default() -> Self {
        MipOptions {
            filter: Filter::Kaiser,
            srgb: true,
            coverage_cutoff: None,
            kaiser_taps: 3,
            kaiser_alpha: 4.0,
        }
    }
}

/// Generate the full chain (level 0 included), returned in display encoding.
pub fn generate(src: &ImageF, opt: &MipOptions) -> Result<Vec<ImageF>> {
    if src.width == 0 || src.height == 0 {
        return Err(GfxError::invalid("image has zero size"));
    }
    let taps = kaiser_taps(opt.kaiser_taps.max(1), opt.kaiser_alpha);
    let mut cur = src.clone();
    if opt.srgb {
        cur.to_linear();
    }
    for p in &mut cur.px {
        for c in 0..3 {
            p[c] *= p[3];
        }
    }
    let base_cov = opt.coverage_cutoff.map(|c| coverage(&cur, c, 1.0));
    let n = mip_count(src.width, src.height);
    let mut out = Vec::with_capacity(n as usize);
    let mut tmp = Vec::new();
    let encode = |img: &ImageF| {
        let mut e = img.clone();
        for p in &mut e.px {
            if p[3] > 1e-6 {
                for c in 0..3 {
                    p[c] /= p[3];
                }
            }
        }
        if opt.srgb {
            e.to_srgb();
        }
        e
    };
    out.push(encode(&cur));
    for _ in 1..n {
        let mut next = downsample(&cur, opt.filter, &taps, &mut tmp);
        if let (Some(cut), Some(target)) = (opt.coverage_cutoff, base_cov) {
            preserve_coverage(&mut next, cut, target);
        }
        out.push(encode(&next));
        cur = next;
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct MemoryRow {
    pub format: &'static str,
    pub level0_bytes: u64,
    pub chain_bytes: u64,
}

pub fn memory_table(w: u32, h: u32) -> Vec<MemoryRow> {
    FORMATS
        .iter()
        .map(|f| MemoryRow {
            format: f.name,
            level0_bytes: surface_bytes(f, w, h),
            chain_bytes: chain_bytes(f, w, h, true),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_sizes_and_memory() {
        assert_eq!(mip_count(256, 64), 9);
        assert_eq!(mip_count(1, 1), 1);
        let rgba = find_format("rgba8").unwrap();
        // 4x4: 64 + 16 + 4 bytes
        assert_eq!(chain_bytes(&rgba, 4, 4, true), 84);
        let bc1 = find_format("BC1").unwrap();
        // 4x4 -> 1 block, 2x2 -> 1 block, 1x1 -> 1 block
        assert_eq!(chain_bytes(&bc1, 4, 4, true), 24);
        assert_eq!(
            surface_bytes(&find_format("ASTC6x6").unwrap(), 13, 7),
            3 * 2 * 16
        );
    }

    #[test]
    fn srgb_correct_box_average() {
        // Black/white checker should average to linear 0.5 => sRGB ~0.735.
        let mut img = ImageF::new(2, 2);
        img.px = vec![
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let opt = MipOptions {
            filter: Filter::Box,
            ..Default::default()
        };
        let chain = generate(&img, &opt).unwrap();
        assert_eq!(chain.len(), 2);
        assert!((chain[1].px[0][0] - 0.7354).abs() < 0.01);
    }

    #[test]
    fn kaiser_preserves_constant_and_coverage() {
        let taps = kaiser_taps(3, 4.0);
        assert!((taps.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        let mut img = ImageF::new(16, 16);
        for (i, p) in img.px.iter_mut().enumerate() {
            let a = if (i % 16 + i / 16) % 3 == 0 { 1.0 } else { 0.3 };
            *p = [0.5, 0.5, 0.5, a];
        }
        let opt = MipOptions {
            coverage_cutoff: Some(0.5),
            ..Default::default()
        };
        let chain = generate(&img, &opt).unwrap();
        assert_eq!(chain.len(), 5);
        let base = coverage(&chain[0], 0.5, 1.0);
        let c2 = coverage(&chain[2], 0.5, 1.0);
        assert!((base - c2).abs() < 0.2, "{base} vs {c2}");
        assert!((chain[3].px[0][0] - 0.5).abs() < 0.02);
    }
}
