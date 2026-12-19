//! Per-pixel overdraw (fill layer count) maps with heat-map output.

use serde::Serialize;

/// Layer-count buffer, reused across frames.
pub struct OverdrawMap {
    pub w: u32,
    pub h: u32,
    counts: Vec<u16>,
    /// Per-row difference buffer (`w + 1` entries per row) for deferred
    /// discs; all zero whenever no deferred disc is pending.
    diff: Vec<i64>,
}

/// Overdraw statistics for one map.
#[derive(Clone, Debug, Default, Serialize)]
pub struct OverdrawStats {
    /// Highest layer count of any pixel.
    pub max_layers: u32,
    /// Mean layers over the whole screen.
    pub mean_layers: f32,
    /// Mean layers over covered pixels only.
    pub mean_covered: f32,
    /// Fraction of pixels covered at all.
    pub coverage: f32,
    /// Fraction of pixels with more than the "hot" layer threshold.
    pub hot_fraction: f32,
}

impl OverdrawMap {
    /// Allocate once.
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            counts: vec![0; (w as usize) * (h as usize)],
            diff: Vec::new(),
        }
    }

    /// Reset counts.
    pub fn clear(&mut self) {
        self.counts.fill(0);
        self.diff.fill(0);
    }

    /// Call `f(y, xa, xb)` for every row span of pixels whose centre lies
    /// inside the disc (clipped to the map).
    #[inline]
    fn disc_spans(&self, cx: f32, cy: f32, r: f32, mut f: impl FnMut(usize, usize, usize)) {
        let r = r.max(0.5);
        let y0 = (cy - r).floor().max(0.0) as i64;
        let y1 = ((cy + r).ceil() as i64).min(self.h as i64 - 1);
        let r2 = r * r;
        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            let span2 = r2 - dy * dy;
            if span2 <= 0.0 {
                continue;
            }
            // Solve the row's horizontal extent analytically: no per-pixel test.
            let half = span2.sqrt();
            let xa = ((cx - half - 0.5).ceil().max(0.0)) as i64;
            let xb = ((cx + half - 0.5).floor() as i64).min(self.w as i64 - 1);
            if xa > xb {
                continue;
            }
            f(y as usize, xa as usize, xb as usize);
        }
    }

    /// Add `weight` layers to every pixel whose centre lies inside the disc.
    #[inline]
    pub fn add_disc(&mut self, cx: f32, cy: f32, r: f32, weight: u16) {
        let w = self.w as usize;
        let mut counts = std::mem::take(&mut self.counts);
        self.disc_spans(cx, cy, r, |y, xa, xb| {
            for c in &mut counts[y * w..][xa..=xb] {
                *c = c.saturating_add(weight);
            }
        });
        self.counts = counts;
    }

    /// Same result as [`add_disc`](Self::add_disc) once [`flush`](Self::flush)
    /// has run, but costs O(rows) instead of O(area): each row span only
    /// updates its two end points in a difference buffer. Weights are
    /// non-negative, so the saturating per-disc sums equal the clamped total.
    #[inline]
    pub fn add_disc_deferred(&mut self, cx: f32, cy: f32, r: f32, weight: u16) {
        let stride = self.w as usize + 1;
        if self.diff.is_empty() {
            self.diff = vec![0; stride * self.h as usize];
        }
        let mut diff = std::mem::take(&mut self.diff);
        let wt = weight as i64;
        self.disc_spans(cx, cy, r, |y, xa, xb| {
            let row = &mut diff[y * stride..][..stride];
            row[xa] += wt;
            row[xb + 1] -= wt;
        });
        self.diff = diff;
    }

    /// Apply every pending [`add_disc_deferred`](Self::add_disc_deferred).
    pub fn flush(&mut self) {
        if self.diff.is_empty() {
            return;
        }
        let stride = self.w as usize + 1;
        let w = self.w as usize;
        for (row, d) in self
            .counts
            .chunks_exact_mut(w.max(1))
            .zip(self.diff.chunks_exact_mut(stride))
        {
            let mut run = 0i64;
            for (c, dv) in row.iter_mut().zip(d.iter_mut()) {
                run += *dv;
                *dv = 0;
                *c = (*c as i64 + run).min(u16::MAX as i64) as u16;
            }
            d[w] = 0;
        }
    }

    /// Compute statistics; `hot` is the layer threshold for `hot_fraction`.
    pub fn stats(&self, hot: u32) -> OverdrawStats {
        let (mut max, mut sum, mut covered, mut hot_n) = (0u32, 0u64, 0u64, 0u64);
        for &c in &self.counts {
            let c = c as u32;
            max = max.max(c);
            sum += c as u64;
            covered += (c > 0) as u64;
            hot_n += (c > hot) as u64;
        }
        let n = self.counts.len().max(1) as f32;
        OverdrawStats {
            max_layers: max,
            mean_layers: sum as f32 / n,
            mean_covered: if covered > 0 {
                sum as f32 / covered as f32
            } else {
                0.0
            },
            coverage: covered as f32 / n,
            hot_fraction: hot_n as f32 / n,
        }
    }

    /// Heat-map RGBA8 (black → blue → green → yellow → red → white),
    /// saturating at `scale` layers.
    pub fn heat_rgba8(&self, scale: u32, out: &mut Vec<u8>) {
        const RAMP: [[f32; 3]; 6] = [
            [0.0, 0.0, 0.0],
            [0.0, 0.2, 1.0],
            [0.0, 0.9, 0.3],
            [1.0, 0.9, 0.0],
            [1.0, 0.1, 0.0],
            [1.0, 1.0, 1.0],
        ];
        out.clear();
        out.reserve(self.counts.len() * 4);
        let inv = 1.0 / scale.max(1) as f32;
        for &c in &self.counts {
            let t = (c as f32 * inv).min(1.0) * 5.0;
            let i = (t as usize).min(4);
            let f = t - i as f32;
            let (a, b) = (RAMP[i], RAMP[i + 1]);
            for k in 0..3 {
                out.push(((a[k] + (b[k] - a[k]) * f) * 255.0 + 0.5) as u8);
            }
            out.push(255);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_area_matches_pi_r2() {
        let mut m = OverdrawMap::new(200, 200);
        m.add_disc(100.0, 100.0, 40.0, 1);
        let s = m.stats(0);
        let area = s.coverage * 200.0 * 200.0;
        let ideal = std::f32::consts::PI * 1600.0;
        assert!((area - ideal).abs() / ideal < 0.02, "{area} vs {ideal}");
        assert_eq!(s.max_layers, 1);
    }

    #[test]
    fn deferred_discs_match_immediate_discs() {
        let (mut a, mut b) = (OverdrawMap::new(97, 61), OverdrawMap::new(97, 61));
        let mut seed = 12345u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 16_777_216.0
        };
        for round in 0..3 {
            for i in 0..400 {
                let (x, y, r) = (rnd() * 140.0 - 20.0, rnd() * 100.0 - 20.0, rnd() * 30.0);
                let wgt = if i % 7 == 0 {
                    30000
                } else {
                    1 + (i % 5) as u16
                };
                a.add_disc(x, y, r, wgt);
                b.add_disc_deferred(x, y, r, wgt);
            }
            b.flush();
            assert_eq!(a.counts, b.counts, "round {round}");
            assert!(a.counts.contains(&u16::MAX), "saturation exercised");
            a.clear();
            b.clear();
        }
    }

    #[test]
    fn layers_stack_and_heatmap_encodes() {
        let mut m = OverdrawMap::new(32, 32);
        for _ in 0..7 {
            m.add_disc(16.0, 16.0, 5.0, 2);
        }
        m.add_disc(-100.0, 5.0, 3.0, 1); // offscreen
        let s = m.stats(10);
        assert_eq!(s.max_layers, 14);
        assert!(s.hot_fraction > 0.0 && (s.mean_covered - 14.0).abs() < 1e-4);
        let mut px = Vec::new();
        m.heat_rgba8(14, &mut px);
        assert_eq!(px.len(), 32 * 32 * 4);
        let centre = &px[(16 * 32 + 16) * 4..][..4];
        assert_eq!(centre, &[255, 255, 255, 255]);
        assert_eq!(&px[..4], &[0, 0, 0, 255]);
    }
}
