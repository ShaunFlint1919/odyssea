//! Procedural colour palettes: harmony schemes in OKLCH, hue-shifted
//! lightness ramps (warm highlights, cool shadows), perceptual distinctness
//! (OKLab ΔE) and WCAG contrast checks.

use crate::rng::Rng;
use crate::{Error, Result};

/// Linear-light conversion of an sRGB channel (0..1).
fn to_lin(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_lin(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB bytes → OKLab.
pub fn srgb_to_oklab(c: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = c.map(|v| to_lin(v as f64 / 255.0));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
    ]
}

/// OKLab → sRGB bytes, plus whether the colour was inside the sRGB gamut.
pub fn oklab_to_srgb(lab: [f64; 3]) -> ([u8; 3], bool) {
    let [ll, a, b] = lab;
    let l = (ll + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m = (ll - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s = (ll - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    let rgb = [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
    ];
    let inside = rgb.iter().all(|&v| (-1e-4..=1.0001).contains(&v));
    (
        rgb.map(|v| (from_lin(v.clamp(0.0, 1.0)) * 255.0).round() as u8),
        inside,
    )
}

/// OKLCH (L 0..1, C ~0..0.37, h in turns) → sRGB, reducing chroma until in gamut.
pub fn oklch(l: f64, mut c: f64, h: f64) -> [u8; 3] {
    let ang = h.rem_euclid(1.0) * std::f64::consts::TAU;
    loop {
        let (rgb, ok) = oklab_to_srgb([l, c * ang.cos(), c * ang.sin()]);
        if ok || c < 1e-3 {
            return rgb;
        }
        c *= 0.92;
    }
}

/// Euclidean OKLab distance (perceptual ΔE, ~0.02 is a just-noticeable step).
pub fn delta_e(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (x, y) = (srgb_to_oklab(a), srgb_to_oklab(b));
    ((x[0] - y[0]).powi(2) + (x[1] - y[1]).powi(2) + (x[2] - y[2]).powi(2)).sqrt()
}

/// WCAG relative luminance.
pub fn luminance(c: [u8; 3]) -> f64 {
    let [r, g, b] = c.map(|v| to_lin(v as f64 / 255.0));
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio (1..21).
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Harmony scheme hue offsets (turns).
pub fn scheme(name: &str) -> Result<&'static [f64]> {
    Ok(match name {
        "mono" => &[0.0],
        "complementary" => &[0.0, 0.5],
        "analogous" => &[-0.083, 0.0, 0.083],
        "triadic" => &[0.0, 0.333, 0.667],
        "split" => &[0.0, 0.417, 0.583],
        "tetradic" => &[0.0, 0.25, 0.5, 0.75],
        other => return Err(Error::Invalid(format!("unknown scheme '{other}'"))),
    })
}

/// Palette parameters.
#[derive(Debug, Clone)]
pub struct PaletteOptions {
    pub offsets: &'static [f64],
    /// Shades per hue ramp.
    pub ramp: usize,
    /// Hue shift (turns) across a ramp: shadows go cool, highlights warm.
    pub hue_shift: f64,
    pub chroma: f64,
    pub min_delta_e: f64,
    pub min_contrast: f64,
    pub attempts: usize,
}

/// A generated palette.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Palette {
    pub base_hue: f64,
    pub ramps: Vec<Vec<String>>,
    pub min_delta_e: f64,
    pub contrast: f64,
    pub attempts: usize,
}

/// Hex `#rrggbb`.
pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Parse `#rrggbb`.
pub fn parse_hex(s: &str) -> Result<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 {
        return Err(Error::Parse(format!("bad colour {s:?}")));
    }
    let v = u32::from_str_radix(h, 16).map_err(|_| Error::Parse(format!("bad colour {s:?}")))?;
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Smallest pairwise ΔE and the extreme-luminance contrast of a colour set.
pub fn measure(cols: &[[u8; 3]]) -> (f64, f64) {
    let labs: Vec<[f64; 3]> = cols.iter().map(|&c| srgb_to_oklab(c)).collect();
    let mut min_de = f64::MAX;
    for i in 0..labs.len() {
        for j in i + 1..labs.len() {
            let d = ((labs[i][0] - labs[j][0]).powi(2)
                + (labs[i][1] - labs[j][1]).powi(2)
                + (labs[i][2] - labs[j][2]).powi(2))
            .sqrt();
            min_de = min_de.min(d);
        }
    }
    let lo = cols
        .iter()
        .copied()
        .min_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    let hi = cols
        .iter()
        .copied()
        .max_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    let ct = match (lo, hi) {
        (Some(a), Some(b)) => contrast(a, b),
        _ => 1.0,
    };
    (if min_de == f64::MAX { 0.0 } else { min_de }, ct)
}

/// Generate one palette meeting the distinctness/contrast thresholds.
pub fn generate(o: &PaletteOptions, rng: &mut Rng) -> Result<Palette> {
    let mut cols = Vec::with_capacity(o.offsets.len() * o.ramp);
    for attempt in 1..=o.attempts.max(1) {
        let base = rng.f64();
        let chroma = o.chroma * rng.range_f64(0.75, 1.15);
        cols.clear();
        let mut ramps = Vec::with_capacity(o.offsets.len());
        for (k, off) in o.offsets.iter().enumerate() {
            let hue = base + off + rng.range_f64(-0.02, 0.02);
            // stagger lightness per ramp so ramps don't collide at equal steps
            let stagger = (k as f64 / o.offsets.len() as f64 - 0.5) * 0.06;
            let mut ramp = Vec::with_capacity(o.ramp);
            for i in 0..o.ramp {
                let t = if o.ramp == 1 {
                    0.5
                } else {
                    i as f64 / (o.ramp - 1) as f64
                };
                let l = (0.18 + 0.74 * t + stagger).clamp(0.05, 0.97);
                // chroma peaks mid-ramp; hue rotates toward warm (yellow ~0.3 turns) in highlights
                let c = chroma * (1.0 - (2.0 * t - 1.0).powi(2) * 0.6);
                let warm = 0.3 - hue.rem_euclid(1.0);
                let dir = if warm.rem_euclid(1.0) < 0.5 {
                    1.0
                } else {
                    -1.0
                };
                let h = hue + dir * o.hue_shift * (t - 0.5);
                let rgb = oklch(l, c, h);
                cols.push(rgb);
                ramp.push(rgb);
            }
            ramps.push(ramp);
        }
        let (de, ct) = measure(&cols);
        if de >= o.min_delta_e && ct >= o.min_contrast {
            return Ok(Palette {
                base_hue: (base * 1000.0).round() / 1000.0,
                ramps: ramps
                    .iter()
                    .map(|r| r.iter().map(|&c| hex(c)).collect())
                    .collect(),
                min_delta_e: (de * 10_000.0).round() / 10_000.0,
                contrast: (ct * 100.0).round() / 100.0,
                attempts: attempt,
            });
        }
    }
    Err(Error::Constraint(format!(
        "no palette reached min ΔE {} and contrast {} in {} attempts",
        o.min_delta_e, o.min_contrast, o.attempts
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_math_roundtrips() {
        for c in [[0u8, 0, 0], [255, 255, 255], [200, 30, 90], [12, 180, 64]] {
            let (back, ok) = oklab_to_srgb(srgb_to_oklab(c));
            assert!(ok);
            for i in 0..3 {
                assert!(
                    (back[i] as i32 - c[i] as i32).abs() <= 1,
                    "{c:?} -> {back:?}"
                );
            }
        }
        assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 1e-9);
        assert_eq!(parse_hex("#ff8000").unwrap(), [255, 128, 0]);
        assert!(parse_hex("#ff80").is_err());
    }

    #[test]
    fn palettes_meet_thresholds_deterministically() {
        let o = PaletteOptions {
            offsets: scheme("triadic").unwrap(),
            ramp: 5,
            hue_shift: 0.08,
            chroma: 0.14,
            min_delta_e: 0.03,
            min_contrast: 7.0,
            attempts: 50,
        };
        let a = generate(&o, &mut Rng::new(8)).unwrap();
        let b = generate(&o, &mut Rng::new(8)).unwrap();
        assert_eq!(a.ramps, b.ramps);
        assert_eq!(a.ramps.len(), 3);
        assert!(a.min_delta_e >= 0.03 && a.contrast >= 7.0);
        let impossible = PaletteOptions {
            min_delta_e: 0.9,
            attempts: 3,
            ..o
        };
        assert!(generate(&impossible, &mut Rng::new(1)).is_err());
    }
}
