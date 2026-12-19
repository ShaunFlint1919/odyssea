//! Perceptual screenshot regression: per-pixel YIQ color delta with
//! anti-aliasing detection (after the pixelmatch approach) and ignore masks.

use crate::common::{QaError, Result};
use image::{Rgba, RgbaImage};
use serde::Serialize;

/// Maximum possible YIQ delta between two colors.
const MAX_YIQ_DELTA: f64 = 35215.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn parse(s: &str) -> Result<Rect> {
        let v: Vec<u32> = s
            .split(',')
            .map(|p| {
                p.trim()
                    .parse::<u32>()
                    .map_err(|e| QaError::Parse(format!("rect '{s}': {e}")))
            })
            .collect::<Result<_>>()?;
        if v.len() != 4 {
            return Err(QaError::Invalid(format!("rect '{s}' must be x,y,w,h")));
        }
        Ok(Rect {
            x: v[0],
            y: v[1],
            w: v[2],
            h: v[3],
        })
    }
    fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.w)
            && y < self.y.saturating_add(self.h)
    }
}

#[derive(Debug, Clone)]
pub struct DiffConfig {
    /// Color sensitivity in [0,1]; smaller is stricter.
    pub threshold: f64,
    /// Treat anti-aliased pixels as non-differences.
    pub ignore_aa: bool,
    pub ignore: Vec<Rect>,
}

impl Default for DiffConfig {
    fn default() -> Self {
        DiffConfig {
            threshold: 0.1,
            ignore_aa: true,
            ignore: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffResult {
    pub width: u32,
    pub height: u32,
    pub compared_pixels: u64,
    pub ignored_pixels: u64,
    pub diff_pixels: u64,
    pub aa_pixels: u64,
    pub mismatch_pct: f64,
}

fn blend(c: f64, a: f64) -> f64 {
    255.0 + (c - 255.0) * a
}

fn yiq(p: &Rgba<u8>) -> (f64, f64, f64) {
    let a = p[3] as f64 / 255.0;
    let (r, g, b) = (
        blend(p[0] as f64, a),
        blend(p[1] as f64, a),
        blend(p[2] as f64, a),
    );
    (
        r * 0.298_895_31 + g * 0.586_622_47 + b * 0.114_482_23,
        r * 0.595_977_99 - g * 0.274_176_47 - b * 0.321_801_52,
        r * 0.211_470_19 - g * 0.522_617_04 + b * 0.311_146_85,
    )
}

/// Signed perceptual delta: sign gives whether `b` is darker (+) or lighter (-).
pub fn color_delta(a: &Rgba<u8>, b: &Rgba<u8>, y_only: bool) -> f64 {
    if a == b {
        return 0.0;
    }
    let (y1, i1, q1) = yiq(a);
    let (y2, i2, q2) = yiq(b);
    let y = y1 - y2;
    if y_only {
        return y;
    }
    let (i, q) = (i1 - i2, q1 - q2);
    let d = 0.5053 * y * y + 0.299 * i * i + 0.1957 * q * q;
    if y1 > y2 {
        -d
    } else {
        d
    }
}

/// Whether pixel (x,y) in `img` looks like an anti-aliased edge pixel and the
/// corresponding region in `other` is a plain edge (pixelmatch heuristic).
fn antialiased(img: &RgbaImage, x: u32, y: u32, other: &RgbaImage) -> bool {
    let (w, h) = img.dimensions();
    let (x0, y0) = (x.saturating_sub(1), y.saturating_sub(1));
    let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
    let mut zeroes = if x == x0 || x == x1 || y == y0 || y == y1 {
        1
    } else {
        0
    };
    let (mut min, mut max) = (0.0f64, 0.0f64);
    let (mut min_xy, mut max_xy) = ((0, 0), (0, 0));
    let c = img.get_pixel(x, y);
    for ny in y0..=y1 {
        for nx in x0..=x1 {
            if nx == x && ny == y {
                continue;
            }
            let d = color_delta(c, img.get_pixel(nx, ny), true);
            if d == 0.0 {
                zeroes += 1;
                if zeroes > 2 {
                    return false;
                }
            } else if d < min {
                min = d;
                min_xy = (nx, ny);
            } else if d > max {
                max = d;
                max_xy = (nx, ny);
            }
        }
    }
    if min == 0.0 || max == 0.0 {
        return false;
    }
    (has_many_siblings(img, min_xy.0, min_xy.1) && has_many_siblings(other, min_xy.0, min_xy.1))
        || (has_many_siblings(img, max_xy.0, max_xy.1)
            && has_many_siblings(other, max_xy.0, max_xy.1))
}

fn has_many_siblings(img: &RgbaImage, x: u32, y: u32) -> bool {
    let (w, h) = img.dimensions();
    let (x0, y0) = (x.saturating_sub(1), y.saturating_sub(1));
    let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
    let mut zeroes = if x == x0 || x == x1 || y == y0 || y == y1 {
        1
    } else {
        0
    };
    let c = img.get_pixel(x, y);
    for ny in y0..=y1 {
        for nx in x0..=x1 {
            if (nx != x || ny != y) && img.get_pixel(nx, ny) == c {
                zeroes += 1;
                if zeroes > 2 {
                    return true;
                }
            }
        }
    }
    false
}

/// Compare two equally sized images; returns the result and a diff image
/// (red = difference, yellow = anti-aliasing, blue = ignored, gray = same).
pub fn diff(a: &RgbaImage, b: &RgbaImage, cfg: &DiffConfig) -> Result<(DiffResult, RgbaImage)> {
    if a.dimensions() != b.dimensions() {
        return Err(QaError::Invalid(format!(
            "image sizes differ: {:?} vs {:?}",
            a.dimensions(),
            b.dimensions()
        )));
    }
    let (w, h) = a.dimensions();
    let max_delta = MAX_YIQ_DELTA * cfg.threshold * cfg.threshold;
    let mut out = RgbaImage::new(w, h);
    let (mut diff_px, mut aa_px, mut ignored) = (0u64, 0u64, 0u64);
    for y in 0..h {
        for x in 0..w {
            let pa = a.get_pixel(x, y);
            if cfg.ignore.iter().any(|r| r.contains(x, y)) {
                ignored += 1;
                out.put_pixel(x, y, Rgba([40, 80, 200, 255]));
                continue;
            }
            let d = color_delta(pa, b.get_pixel(x, y), false);
            if d.abs() > max_delta {
                if cfg.ignore_aa && (antialiased(a, x, y, b) || antialiased(b, x, y, a)) {
                    aa_px += 1;
                    out.put_pixel(x, y, Rgba([255, 255, 0, 255]));
                } else {
                    diff_px += 1;
                    out.put_pixel(x, y, Rgba([255, 0, 0, 255]));
                }
            } else {
                let (yv, _, _) = yiq(pa);
                let g = blend(yv, 0.1).clamp(0.0, 255.0) as u8;
                out.put_pixel(x, y, Rgba([g, g, g, 255]));
            }
        }
    }
    let total = w as u64 * h as u64;
    let compared = total - ignored;
    let mismatch_pct = if compared > 0 {
        diff_px as f64 / compared as f64 * 100.0
    } else {
        0.0
    };
    Ok((
        DiffResult {
            width: w,
            height: h,
            compared_pixels: compared,
            ignored_pixels: ignored,
            diff_pixels: diff_px,
            aa_pixels: aa_px,
            mismatch_pct,
        },
        out,
    ))
}

pub fn load(path: &std::path::Path) -> Result<RgbaImage> {
    Ok(image::open(path)
        .map_err(|e| QaError::Image(format!("{}: {e}", path.display())))?
        .to_rgba8())
}

/// Procedurally draw a deterministic "game screenshot": sky gradient, ground,
/// an anti-aliased disc (sun), a HUD bar and a score box whose content depends
/// on `variant`. `shift` moves the disc by sub-pixel amounts (AA-only change).
pub fn synth(w: u32, h: u32, variant: u32, shift: f64) -> RgbaImage {
    let mut img = RgbaImage::new(w, h);
    let (cx, cy, r) = (w as f64 * 0.7 + shift, h as f64 * 0.3, h as f64 * 0.12);
    for y in 0..h {
        for x in 0..w {
            let t = y as f64 / h as f64;
            let mut c = if t < 0.65 {
                [(80.0 + 100.0 * t) as u8, (140.0 + 80.0 * t) as u8, 230, 255]
            } else {
                [60, 140, 60, 255]
            };
            // AA disc via 4x4 supersampling
            let mut cov = 0.0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f64 + (sx as f64 + 0.5) / 4.0;
                    let py = y as f64 + (sy as f64 + 0.5) / 4.0;
                    if (px - cx).powi(2) + (py - cy).powi(2) <= r * r {
                        cov += 1.0 / 16.0;
                    }
                }
            }
            for k in 0..3 {
                let sun = [250.0, 220.0, 60.0][k];
                c[k] = (c[k] as f64 * (1.0 - cov) + sun * cov).round() as u8;
            }
            if y < h / 12 {
                c = [20, 20, 30, 255];
            }
            // score box: variant changes the digit-like bars
            let bx = w / 40;
            if y < h / 12 && x >= bx && x < bx + w / 4 {
                let col = (x - bx) / (w / 40).max(1);
                if (col + variant).is_multiple_of(3) {
                    c = [240, 240, 240, 255];
                }
            }
            img.put_pixel(x, y, Rgba(c));
        }
    }
    // variant 2+: a missing ground object (regression)
    if variant >= 2 {
        for y in (h * 3 / 4)..(h * 9 / 10) {
            for x in (w / 5)..(w * 2 / 5) {
                img.put_pixel(x, y, Rgba([200, 40, 40, 255]));
            }
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_images_match() {
        let a = synth(64, 48, 0, 0.0);
        let (r, _) = diff(&a, &a, &DiffConfig::default()).unwrap();
        assert_eq!(r.diff_pixels, 0);
        assert_eq!(r.mismatch_pct, 0.0);
    }

    #[test]
    fn subpixel_shift_is_mostly_aa_and_real_change_is_detected() {
        let a = synth(160, 120, 0, 0.0);
        let b = synth(160, 120, 0, 0.4);
        let (r, _) = diff(&a, &b, &DiffConfig::default()).unwrap();
        assert!(r.mismatch_pct < 0.5, "{}", r.mismatch_pct);
        let c = synth(160, 120, 2, 0.0);
        let (r2, img) = diff(&a, &c, &DiffConfig::default()).unwrap();
        assert!(r2.mismatch_pct > 3.0);
        assert_eq!(img.get_pixel(50, 100)[0], 255);
    }

    #[test]
    fn ignore_region_and_size_mismatch() {
        let a = synth(160, 120, 0, 0.0);
        let c = synth(160, 120, 1, 0.0);
        let cfg = DiffConfig {
            ignore: vec![Rect::parse("0,0,160,10").unwrap()],
            ..Default::default()
        };
        let (r, _) = diff(&a, &c, &cfg).unwrap();
        assert_eq!(r.diff_pixels, 0);
        assert!(diff(&a, &synth(10, 10, 0, 0.0), &cfg).is_err());
    }
}
