//! `retro-crt`: CRT-style preview filter for screenshots.
//!
//! Pipeline (all in linear light): integer upscale → barrel curvature
//! (output → source remap, black outside the tube) → Gaussian beam
//! scanlines whose width grows with brightness → phosphor mask (aperture
//! grille, slot mask or shadow-mask dots) → bloom (bright-pass + separable
//! Gaussian blur) → vignette → seeded grain → back to sRGB.

use crate::common::{Img, Result, RetroError, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mask {
    None,
    Aperture,
    Slot,
    Shadow,
}

impl Mask {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "none" => Ok(Mask::None),
            "aperture" | "grille" => Ok(Mask::Aperture),
            "slot" => Ok(Mask::Slot),
            "shadow" | "dot" => Ok(Mask::Shadow),
            _ => Err(RetroError::invalid(format!(
                "unknown mask '{s}' (none, aperture, slot, shadow)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Params {
    pub scale: usize,
    pub scanlines: f32,
    pub mask: Mask,
    pub mask_strength: f32,
    pub bloom: f32,
    pub bloom_threshold: f32,
    pub bloom_radius: usize,
    pub curvature: f32,
    pub vignette: f32,
    pub grain: f32,
    pub seed: u64,
}

impl Params {
    /// Plain integer upscale, every effect off.
    pub fn plain(scale: usize) -> Self {
        Params {
            scale,
            scanlines: 0.0,
            mask: Mask::None,
            mask_strength: 0.0,
            bloom: 0.0,
            bloom_threshold: 0.7,
            bloom_radius: 4,
            curvature: 0.0,
            vignette: 0.0,
            grain: 0.0,
            seed: 1,
        }
    }
}

fn to_lin(c: u8) -> f32 {
    (c as f32 / 255.0).powf(2.2)
}
fn to_srgb(v: f32) -> u8 {
    (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8
}

fn luma(p: [f32; 3]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

/// Separable Gaussian blur of a linear RGB buffer.
fn blur(buf: &[[f32; 3]], w: usize, h: usize, radius: usize) -> Vec<[f32; 3]> {
    let sigma = (radius as f32 / 2.0).max(0.5);
    let k: Vec<f32> = (0..=2 * radius)
        .map(|i| (-((i as f32 - radius as f32).powi(2)) / (2.0 * sigma * sigma)).exp())
        .collect();
    let norm: f32 = k.iter().sum();
    let pass = |src: &[[f32; 3]], horizontal: bool| -> Vec<[f32; 3]> {
        let mut out = vec![[0f32; 3]; src.len()];
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0f32; 3];
                for (i, kv) in k.iter().enumerate() {
                    let o = i as i64 - radius as i64;
                    let (sx, sy) = if horizontal {
                        ((x as i64 + o).clamp(0, w as i64 - 1) as usize, y)
                    } else {
                        (x, (y as i64 + o).clamp(0, h as i64 - 1) as usize)
                    };
                    let s = src[sy * w + sx];
                    for c in 0..3 {
                        acc[c] += s[c] * kv;
                    }
                }
                out[y * w + x] = [acc[0] / norm, acc[1] / norm, acc[2] / norm];
            }
        }
        out
    };
    pass(&pass(buf, true), false)
}

fn mask_weights(mask: Mask, x: usize, y: usize, scale: usize) -> [f32; 3] {
    let lit = [1.0, 0.0, 0.0];
    let rot = |i: usize| [lit[i % 3], lit[(i + 2) % 3], lit[(i + 1) % 3]];
    match mask {
        Mask::None => [1.0; 3],
        Mask::Aperture => rot(x % 3),
        Mask::Slot => {
            let triad = x / 3;
            let row = (y + if triad % 2 == 1 { scale.max(2) / 2 } else { 0 }) % scale.max(2);
            if row == 0 {
                [0.0; 3]
            } else {
                rot(x % 3)
            }
        }
        Mask::Shadow => rot((x + y % 2 * 2) % 3),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub input: [usize; 2],
    pub output: [usize; 2],
    pub mean_luma_in: f32,
    pub mean_luma_out: f32,
    pub brightness_loss: f32,
}

pub fn apply(src: &Img, p: &Params) -> Result<(Img, Stats)> {
    if p.scale == 0 || p.scale > 16 {
        return Err(RetroError::invalid("scale must be 1..=16"));
    }
    if src.w == 0 || src.h == 0 {
        return Err(RetroError::invalid("empty image"));
    }
    let (w, h) = (src.w * p.scale, src.h * p.scale);
    let lin: Vec<[f32; 3]> = src
        .px
        .iter()
        .map(|c| [to_lin(c[0]), to_lin(c[1]), to_lin(c[2])])
        .collect();
    let mut buf = vec![[0f32; 3]; w * h];
    let mut rng = Rng::new(p.seed);
    for oy in 0..h {
        for ox in 0..w {
            // Normalised output coordinates in [-1, 1].
            let (u, v) = (
                (ox as f32 + 0.5) / w as f32 * 2.0 - 1.0,
                (oy as f32 + 0.5) / h as f32 * 2.0 - 1.0,
            );
            let (cu, cv) = (
                u * (1.0 + p.curvature * v * v),
                v * (1.0 + p.curvature * u * u),
            );
            if cu.abs() > 1.0 || cv.abs() > 1.0 {
                continue; // outside the tube: black
            }
            let fx = (cu + 1.0) * 0.5 * src.w as f32;
            let fy = (cv + 1.0) * 0.5 * src.h as f32;
            let (sx, sy) = ((fx as usize).min(src.w - 1), (fy as usize).min(src.h - 1));
            let mut c = lin[sy * src.w + sx];
            if p.scanlines > 0.0 {
                // Beam profile across the source row; brighter = wider beam.
                let t = fy - fy.floor() - 0.5;
                let sigma = 0.18 + 0.2 * luma(c).sqrt();
                let wgt = (-(t * t) / (2.0 * sigma * sigma)).exp();
                let f = 1.0 - p.scanlines * (1.0 - wgt);
                for ch in &mut c {
                    *ch *= f;
                }
            }
            if p.mask != Mask::None && p.mask_strength > 0.0 {
                let m = mask_weights(p.mask, ox, oy, p.scale);
                for k in 0..3 {
                    // Lit phosphor gets a boost to compensate for dark ones.
                    c[k] *= (1.0 - p.mask_strength) + p.mask_strength * m[k] * 2.2;
                }
            }
            buf[oy * w + ox] = c;
        }
    }
    if p.bloom > 0.0 {
        let bright: Vec<[f32; 3]> = buf
            .iter()
            .map(|c| {
                let l = luma(*c);
                let k =
                    ((l - p.bloom_threshold) / (1.0 - p.bloom_threshold).max(1e-3)).clamp(0.0, 1.0);
                [c[0] * k, c[1] * k, c[2] * k]
            })
            .collect();
        let glow = blur(
            &bright,
            w,
            h,
            p.bloom_radius.max(1) * p.scale.max(1) / 2 + 1,
        );
        for (c, g) in buf.iter_mut().zip(&glow) {
            for k in 0..3 {
                c[k] += g[k] * p.bloom;
            }
        }
    }
    let mut out = Img::new(w, h, [0, 0, 0, 255]);
    for oy in 0..h {
        for ox in 0..w {
            let (u, v) = (
                (ox as f32 + 0.5) / w as f32 * 2.0 - 1.0,
                (oy as f32 + 0.5) / h as f32 * 2.0 - 1.0,
            );
            let vig = 1.0 - p.vignette * (u * u * v * v * 4.0).min(1.0).sqrt() * 0.9;
            let grain = if p.grain > 0.0 {
                (rng.next_f32() - 0.5) * p.grain
            } else {
                0.0
            };
            let c = buf[oy * w + ox];
            out.px[oy * w + ox] = [
                to_srgb(c[0] * vig + grain),
                to_srgb(c[1] * vig + grain),
                to_srgb(c[2] * vig + grain),
                255,
            ];
        }
    }
    let mean = |img: &Img| {
        img.px
            .iter()
            .map(|c| luma([to_lin(c[0]), to_lin(c[1]), to_lin(c[2])]))
            .sum::<f32>()
            / img.px.len() as f32
    };
    let (mi, mo) = (mean(src), mean(&out));
    let stats = Stats {
        input: [src.w, src.h],
        output: [w, h],
        mean_luma_in: mi,
        mean_luma_out: mo,
        brightness_loss: if mi > 0.0 { 1.0 - mo / mi } else { 0.0 },
    };
    Ok((out, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> Img {
        let mut i = Img::new(4, 4, [200, 120, 40, 255]);
        i.set(1, 2, [255, 255, 255, 255]);
        i
    }

    #[test]
    fn plain_is_exact_nearest_upscale() {
        let s = src();
        let (o, st) = apply(&s, &Params::plain(3)).unwrap();
        assert_eq!((o.w, o.h), (12, 12));
        for y in 0..12 {
            for x in 0..12 {
                assert_eq!(o.get(x, y), s.get(x / 3, y / 3), "{x},{y}");
            }
        }
        assert!(st.brightness_loss.abs() < 0.01);
    }

    #[test]
    fn scanlines_darken_row_edges_and_curvature_blacks_corners() {
        let s = src();
        let mut p = Params::plain(4);
        p.scanlines = 0.8;
        let (o, _) = apply(&s, &p).unwrap();
        let centre = o.get(0, 1)[0] as u32 + o.get(0, 2)[0] as u32;
        let edge = o.get(0, 0)[0] as u32 + o.get(0, 3)[0] as u32;
        assert!(edge < centre, "edge {edge} centre {centre}");
        p.curvature = 0.3;
        let (o2, _) = apply(&s, &p).unwrap();
        assert_eq!(o2.get(0, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn grain_is_seeded() {
        let mut p = Params::plain(2);
        p.grain = 0.1;
        let a = apply(&src(), &p).unwrap().0;
        let b = apply(&src(), &p).unwrap().0;
        assert_eq!(a, b);
        p.seed = 2;
        assert_ne!(a, apply(&src(), &p).unwrap().0);
    }
}
