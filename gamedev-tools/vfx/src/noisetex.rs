//! Tileable noise texture synthesis (periodic-lattice fBm), channel packing
//! and seam measurement. Rows are generated in parallel with rayon.

use crate::error::{Result, VfxError};
use crate::noise::{fbm2, NoiseKind};
use rayon::prelude::*;
use serde::Serialize;

/// One output channel: `kind:cells[:octaves[:gain]]`, e.g. `perlin:4:5:0.5`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ChannelSpec {
    pub kind: NoiseKind,
    /// Lattice cells across the texture (= tiling period).
    pub cells: u32,
    pub octaves: u32,
    pub gain: f32,
    pub invert: bool,
}

impl ChannelSpec {
    /// Parse `kind:cells[:octaves[:gain]]`, optional leading `!` inverts.
    pub fn parse(s: &str) -> Result<Self> {
        let (invert, body) = s.strip_prefix('!').map_or((false, s), |b| (true, b));
        let parts: Vec<&str> = body.split(':').collect();
        let bad = || {
            VfxError::Invalid(format!(
                "bad channel spec '{s}' (kind:cells[:octaves[:gain]])"
            ))
        };
        let kind = match parts[0] {
            "value" => NoiseKind::Value,
            "perlin" => NoiseKind::Perlin,
            "worley" => NoiseKind::Worley,
            "cells" => NoiseKind::Cells,
            _ => return Err(bad()),
        };
        let num = |i: usize, d: f32| {
            parts
                .get(i)
                .map_or(Ok(d), |v| v.parse::<f32>().map_err(|_| bad()))
        };
        let cells = num(1, 4.0)? as u32;
        let octaves = num(2, 1.0)? as u32;
        let gain = num(3, 0.5)?;
        if cells == 0 || octaves == 0 || octaves > 12 || parts.len() > 4 {
            return Err(bad());
        }
        Ok(Self {
            kind,
            cells,
            octaves,
            gain,
            invert,
        })
    }
}

/// Generate a `size x size` RGBA8 texture. One spec fills RGB (grey, A=255);
/// 2-4 specs are packed into R, G, B, A (missing channels: 0, alpha 255).
pub fn generate(size: u32, specs: &[ChannelSpec], seed: u32, tile: bool) -> Result<Vec<u8>> {
    if specs.is_empty() || specs.len() > 4 || size == 0 {
        return Err(VfxError::Invalid(
            "need 1-4 channel specs and size > 0".into(),
        ));
    }
    let s = size as usize;
    let mut out = vec![0u8; s * s * 4];
    let inv = 1.0 / size as f32;
    out.par_chunks_mut(s * 4).enumerate().for_each(|(y, row)| {
        for (c, spec) in specs.iter().enumerate() {
            let period = if tile { spec.cells as i32 } else { 0 };
            let cs = seed.wrapping_add((c as u32).wrapping_mul(0x632B_E5AB));
            let fy = (y as f32 + 0.5) * inv * spec.cells as f32;
            for x in 0..s {
                let fx = (x as f32 + 0.5) * inv * spec.cells as f32;
                let mut v = fbm2(spec.kind, fx, fy, cs, period, spec.octaves, spec.gain);
                if spec.invert {
                    v = 1.0 - v;
                }
                let b = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                if specs.len() == 1 {
                    row[x * 4..x * 4 + 3].fill(b);
                } else {
                    row[x * 4 + c] = b;
                }
            }
        }
        if specs.len() < 4 {
            for px in row.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    });
    Ok(out)
}

/// Per-channel statistics.
#[derive(Clone, Debug, Serialize)]
pub struct ChannelStats {
    pub min: u8,
    pub max: u8,
    pub mean: f32,
    /// Mean |difference| across the wrap seams (left/right and top/bottom).
    pub seam: f32,
    /// Mean |difference| between interior neighbours.
    pub interior: f32,
    /// seam / interior: ~1 for seamless textures, >> 1 when tiling breaks.
    pub seam_ratio: f32,
}

/// Measure channel `c` of an RGBA8 square texture.
pub fn stats(data: &[u8], size: u32, c: usize) -> ChannelStats {
    let s = size as usize;
    let at = |x: usize, y: usize| data[(y * s + x) * 4 + c] as i32;
    let (mut min, mut max, mut sum) = (255u8, 0u8, 0u64);
    let (mut interior, mut ni) = (0u64, 0u64);
    for y in 0..s {
        for x in 0..s {
            let v = at(x, y);
            min = min.min(v as u8);
            max = max.max(v as u8);
            sum += v as u64;
            if x + 1 < s {
                interior += (v - at(x + 1, y)).unsigned_abs() as u64;
                ni += 1;
            }
            if y + 1 < s {
                interior += (v - at(x, y + 1)).unsigned_abs() as u64;
                ni += 1;
            }
        }
    }
    let mut seam = 0u64;
    for i in 0..s {
        seam += (at(s - 1, i) - at(0, i)).unsigned_abs() as u64;
        seam += (at(i, s - 1) - at(i, 0)).unsigned_abs() as u64;
    }
    let seam = seam as f32 / (2 * s) as f32;
    let interior = interior as f32 / ni.max(1) as f32;
    ChannelStats {
        min,
        max,
        mean: sum as f32 / (s * s) as f32,
        seam,
        interior,
        seam_ratio: seam / interior.max(1e-3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        let s = ChannelSpec::parse("!worley:8:3:0.6").unwrap();
        assert!(s.invert && s.kind == NoiseKind::Worley && s.cells == 8 && s.octaves == 3);
        assert!((s.gain - 0.6).abs() < 1e-6);
        assert!(ChannelSpec::parse("plasma:4").is_err());
        assert!(ChannelSpec::parse("perlin:0").is_err());
    }

    #[test]
    fn tiled_texture_is_seamless_untiled_is_not() {
        let spec = [ChannelSpec::parse("perlin:4:4").unwrap()];
        let tiled = generate(64, &spec, 11, true).unwrap();
        let free = generate(64, &spec, 11, false).unwrap();
        let a = stats(&tiled, 64, 0);
        let b = stats(&free, 64, 0);
        assert!(a.seam_ratio < 2.0, "tiled ratio {}", a.seam_ratio);
        assert!(
            b.seam_ratio > a.seam_ratio * 2.0,
            "untiled {} vs {}",
            b.seam_ratio,
            a.seam_ratio
        );
        assert_eq!(tiled, generate(64, &spec, 11, true).unwrap());
    }

    #[test]
    fn packs_channels() {
        let specs: Vec<ChannelSpec> = ["value:4", "worley:4", "cells:2"]
            .iter()
            .map(|s| ChannelSpec::parse(s).unwrap())
            .collect();
        let d = generate(16, &specs, 1, true).unwrap();
        assert!(d.chunks_exact(4).all(|p| p[3] == 255));
        assert_ne!(stats(&d, 16, 0).mean, stats(&d, 16, 1).mean);
    }
}
