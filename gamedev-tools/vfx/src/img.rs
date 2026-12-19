//! Float accumulation canvas with splat rasterisation, and PNG helpers.

use crate::error::{Result, VfxError};
use std::path::Path;

/// Premultiplied RGBA float canvas, reused across frames (no per-frame alloc).
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    acc: Vec<[f32; 4]>,
    bytes: Vec<u8>,
}

impl Canvas {
    /// Allocate a canvas once.
    pub fn new(w: u32, h: u32) -> Self {
        let n = (w as usize) * (h as usize);
        Self {
            w,
            h,
            acc: vec![[0.0; 4]; n],
            bytes: vec![0; n * 4],
        }
    }

    /// Reset to transparent black.
    pub fn clear(&mut self) {
        self.acc.fill([0.0; 4]);
    }

    /// Rasterise a soft disc at pixel centre `(cx, cy)` with radius `r` (px).
    /// `additive` accumulates light; otherwise premultiplied "over".
    #[inline]
    pub fn splat(&mut self, cx: f32, cy: f32, r: f32, color: [f32; 4], additive: bool) {
        let r = r.max(0.5);
        let x0 = ((cx - r).floor().max(0.0)) as i64;
        let y0 = ((cy - r).floor().max(0.0)) as i64;
        let x1 = ((cx + r).ceil() as i64).min(self.w as i64 - 1);
        let y1 = ((cy + r).ceil() as i64).min(self.h as i64 - 1);
        if x0 > x1 || y0 > y1 {
            return;
        }
        let inv_r2 = 1.0 / (r * r);
        let a = color[3].clamp(0.0, 1.0);
        let (pr, pg, pb) = (color[0] * a, color[1] * a, color[2] * a);
        let w = self.w as usize;
        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            let dy2 = dy * dy;
            let row = &mut self.acc[y as usize * w + x0 as usize..=y as usize * w + x1 as usize];
            let mut dx = x0 as f32 + 0.5 - cx;
            for px in row.iter_mut() {
                let d2 = (dx * dx + dy2) * inv_r2;
                dx += 1.0;
                if d2 >= 1.0 {
                    continue;
                }
                let k = (1.0 - d2) * (1.0 - d2);
                if additive {
                    px[0] += pr * k;
                    px[1] += pg * k;
                    px[2] += pb * k;
                    px[3] += a * k;
                } else {
                    let ak = a * k;
                    let inv = 1.0 - ak;
                    px[0] = pr * k + px[0] * inv;
                    px[1] = pg * k + px[1] * inv;
                    px[2] = pb * k + px[2] * inv;
                    px[3] = ak + px[3] * inv;
                }
            }
        }
    }

    /// Un-premultiply, tone-map (soft clip on light, hard clip alpha) into
    /// straight-alpha 8-bit RGBA.
    pub fn to_rgba8(&mut self) -> &[u8] {
        for (px, out) in self.acc.iter().zip(self.bytes.chunks_exact_mut(4)) {
            let inv_a = 1.0 / px[3].clamp(1e-6, 1.0);
            for c in 0..3 {
                let v = px[c] * inv_a;
                let t = if v <= 1.0 {
                    v * 0.9
                } else {
                    0.9 + 0.1 * (1.0 - (-(v - 1.0)).exp())
                };
                out[c] = (t.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
            out[3] = (px[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        &self.bytes
    }

    /// Fraction of pixels with any coverage.
    pub fn coverage(&self) -> f32 {
        let lit = self.acc.iter().filter(|p| p[3] > 1e-3).count();
        lit as f32 / self.acc.len().max(1) as f32
    }
}

/// Save an RGBA8 buffer as PNG, creating parent dirs.
pub fn save_rgba(path: &Path, w: u32, h: u32, data: &[u8]) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|source| VfxError::Io {
            path: p.display().to_string(),
            source,
        })?;
    }
    image::save_buffer(path, data, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| VfxError::Image(format!("{}: {e}", path.display())))
}

/// Load any PNG as RGBA8.
pub fn load_rgba(path: &Path) -> Result<image::RgbaImage> {
    image::open(path)
        .map(|i| i.to_rgba8())
        .map_err(|e| VfxError::Image(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additive_splat_accumulates_and_clips_offscreen() {
        let mut c = Canvas::new(16, 16);
        c.splat(8.0, 8.0, 3.0, [1.0, 0.5, 0.0, 1.0], true);
        c.splat(8.0, 8.0, 3.0, [1.0, 0.5, 0.0, 1.0], true);
        let centre = c.acc[7 * 16 + 7];
        assert!(centre[0] > 1.5 && centre[2] == 0.0);
        c.splat(-50.0, -50.0, 3.0, [1.0; 4], true); // fully clipped, must not panic
        assert!(c.coverage() > 0.05 && c.coverage() < 0.2);
    }

    #[test]
    fn alpha_over_saturates_at_one() {
        let mut c = Canvas::new(4, 4);
        for _ in 0..50 {
            c.splat(2.0, 2.0, 4.0, [0.2, 0.4, 0.6, 1.0], false);
        }
        let p = c.acc[2 * 4 + 2];
        assert!(p[3] <= 1.0 + 1e-5 && p[3] > 0.99);
        let bytes = c.to_rgba8();
        assert_eq!(bytes.len(), 64);
    }
}
