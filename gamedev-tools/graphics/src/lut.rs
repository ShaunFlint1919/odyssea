//! `gfx-lut`: generates colour-grading 3D LUTs (`.cube`) from grading
//! parameters (white balance via Bradford chromatic adaptation, exposure,
//! log contrast, saturation, lift / gamma / gain), applies LUTs to PNGs with
//! tetrahedral interpolation, and validates `.cube` files.

use crate::common::{
    linear_to_srgb, luma, push_fixed, srgb_to_linear, u8_level, GfxError, ImageF, Result, U8_LEVELS,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grade {
    pub exposure: f32,
    pub contrast: f32,
    pub pivot: f32,
    pub saturation: f32,
    pub lift: [f32; 3],
    pub gamma: [f32; 3],
    pub gain: [f32; 3],
    /// Scene white temperature in Kelvin (6504 = neutral D65).
    pub temperature: f32,
    /// Green/magenta shift, -1..1.
    pub tint: f32,
}

impl Default for Grade {
    fn default() -> Self {
        Grade {
            exposure: 0.0,
            contrast: 1.0,
            pivot: 0.18,
            saturation: 1.0,
            lift: [0.0; 3],
            gamma: [1.0; 3],
            gain: [1.0; 3],
            temperature: 6504.0,
            tint: 0.0,
        }
    }
}

/// CIE xy chromaticity of a CCT (Kim et al. cubic Planckian approximation).
pub fn cct_to_xy(t: f32) -> [f64; 2] {
    let t = t.clamp(1667.0, 25000.0) as f64;
    let (t2, t3) = (t * t, t * t * t);
    let x = if t <= 4000.0 {
        -0.2661239e9 / t3 - 0.2343589e6 / t2 + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / t3 + 2.1070379e6 / t2 + 0.2226347e3 / t + 0.240390
    };
    let (x2, x3) = (x * x, x * x * x);
    let y = if t <= 2222.0 {
        -1.1063814 * x3 - 1.34811020 * x2 + 2.18555832 * x - 0.20219683
    } else if t <= 4000.0 {
        -0.9549476 * x3 - 1.37418593 * x2 + 2.09137015 * x - 0.16748867
    } else {
        3.0817580 * x3 - 5.87338670 * x2 + 3.75112997 * x - 0.37001483
    };
    [x, y]
}

type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn mul_v(a: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

const SRGB_TO_XYZ: M3 = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];
const XYZ_TO_SRGB: M3 = [
    [3.2404542, -1.5371385, -0.4985314],
    [-0.9692660, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
];
const BRADFORD: M3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];
const BRADFORD_INV: M3 = [
    [0.9869929, -0.1470543, 0.1599627],
    [0.4323053, 0.5183603, 0.0492912],
    [-0.0085287, 0.0400428, 0.9684867],
];

/// Linear-sRGB matrix that adapts a scene lit at `temperature` to D65.
pub fn white_balance_matrix(temperature: f32, tint: f32) -> M3 {
    let xy_to_xyz = |xy: [f64; 2]| [xy[0] / xy[1], 1.0, (1.0 - xy[0] - xy[1]) / xy[1]];
    let src = xy_to_xyz(cct_to_xy(temperature));
    // Relative to the Planckian white at 6504 K so the neutral setting is an
    // exact identity.
    let dst = xy_to_xyz(cct_to_xy(6504.0));
    let (ls, ld) = (mul_v(&BRADFORD, src), mul_v(&BRADFORD, dst));
    let mut d = [[0.0; 3]; 3];
    for i in 0..3 {
        d[i][i] = ld[i] / ls[i];
    }
    let adapt = mul(&BRADFORD_INV, &mul(&d, &BRADFORD));
    let mut m = mul(&XYZ_TO_SRGB, &mul(&adapt, &SRGB_TO_XYZ));
    // Tint: scale green against red/blue.
    let g = 1.0 - 0.2 * tint.clamp(-1.0, 1.0) as f64;
    for v in &mut m[1] {
        *v *= g;
    }
    m
}

/// Grade one linear-light colour.
pub fn grade_linear(c: [f32; 3], g: &Grade, wb: &M3) -> [f32; 3] {
    let v = mul_v(wb, c.map(|x| x as f64));
    let mut c = v.map(|x| (x as f32) * 2f32.powf(g.exposure));
    // Contrast in log2 space around the pivot.
    let p = g.pivot.max(1e-4);
    for x in &mut c {
        let lx = (x.max(1e-6) / p).log2() * g.contrast;
        *x = p * lx.exp2();
    }
    let y = luma(c[0], c[1], c[2]);
    for x in &mut c {
        *x = y + (*x - y) * g.saturation;
    }
    // ASC-CDL-like lift/gamma/gain applied in display space.
    for (i, x) in c.iter_mut().enumerate() {
        let d = linear_to_srgb(x.max(0.0));
        let d = (d * g.gain[i] + g.lift[i] * (1.0 - d)).clamp(0.0, 1.0);
        let d = d.powf(1.0 / g.gamma[i].max(1e-3));
        *x = srgb_to_linear(d);
    }
    c
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lut3d {
    pub size: usize,
    pub title: String,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Red-fastest ordering, as in the .cube spec.
    pub data: Vec<[f32; 3]>,
}

/// Generate a LUT mapping sRGB-encoded input to sRGB-encoded output.
pub fn generate(g: &Grade, size: usize, title: &str) -> Result<Lut3d> {
    if !(2..=256).contains(&size) {
        return Err(GfxError::invalid("LUT size must be within 2..=256"));
    }
    let wb = white_balance_matrix(g.temperature, g.tint);
    let mut data = Vec::with_capacity(size * size * size);
    let s = (size - 1) as f32;
    for b in 0..size {
        for gi in 0..size {
            for r in 0..size {
                let enc = [r as f32 / s, gi as f32 / s, b as f32 / s];
                let lin = enc.map(srgb_to_linear);
                data.push(grade_linear(lin, g, &wb).map(linear_to_srgb));
            }
        }
    }
    Ok(Lut3d {
        size,
        title: title.into(),
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        data,
    })
}

pub fn to_cube(l: &Lut3d) -> String {
    let mut s = String::with_capacity(l.data.len() * 28 + 128);
    let _ = writeln!(s, "TITLE \"{}\"", l.title);
    let _ = writeln!(s, "LUT_3D_SIZE {}", l.size);
    let _ = writeln!(
        s,
        "DOMAIN_MIN {} {} {}",
        l.domain_min[0], l.domain_min[1], l.domain_min[2]
    );
    let _ = writeln!(
        s,
        "DOMAIN_MAX {} {} {}",
        l.domain_max[0], l.domain_max[1], l.domain_max[2]
    );
    for c in &l.data {
        // Same text as `{:.6}` of each f32 (an f32 prints like its exact
        // f64 widening).
        for (k, &v) in c.iter().enumerate() {
            if k > 0 {
                s.push(' ');
            }
            push_fixed(&mut s, v as f64, 6);
        }
        s.push('\n');
    }
    s
}

/// Parse a `.cube` file, validating sizes and values.
pub fn parse_cube(text: &str, what: &str) -> Result<Lut3d> {
    let err = |m: String| GfxError::parse(what, m);
    let mut l = Lut3d {
        size: 0,
        title: String::new(),
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        data: Vec::new(),
    };
    let three = |toks: &[&str], ln: usize| -> Result<[f32; 3]> {
        if toks.len() != 3 {
            return Err(err(format!("line {ln}: expected 3 values")));
        }
        let mut v = [0.0f32; 3];
        for (o, t) in v.iter_mut().zip(toks) {
            *o = t
                .parse()
                .map_err(|_| err(format!("line {ln}: bad number '{t}'")))?;
            if !o.is_finite() {
                return Err(err(format!("line {ln}: non-finite value")));
            }
        }
        Ok(v)
    };
    for (i, line) in text.lines().enumerate() {
        let ln = i + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        match toks[0] {
            "TITLE" => l.title = line[5..].trim().trim_matches('"').to_string(),
            "LUT_3D_SIZE" => {
                l.size = toks
                    .get(1)
                    .and_then(|t| t.parse().ok())
                    .filter(|n| (2..=256).contains(n))
                    .ok_or_else(|| err(format!("line {ln}: bad LUT_3D_SIZE")))?;
                l.data.reserve(l.size.pow(3));
            }
            "LUT_1D_SIZE" => return Err(err("1D LUTs are not supported".into())),
            "DOMAIN_MIN" => l.domain_min = three(&toks[1..], ln)?,
            "DOMAIN_MAX" => l.domain_max = three(&toks[1..], ln)?,
            t if t.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
            _ => {
                if l.size == 0 {
                    return Err(err(format!("line {ln}: data before LUT_3D_SIZE")));
                }
                l.data.push(three(&toks, ln)?);
            }
        }
    }
    if l.size == 0 {
        return Err(err("missing LUT_3D_SIZE".into()));
    }
    if l.data.len() != l.size.pow(3) {
        return Err(err(format!(
            "expected {} entries, found {}",
            l.size.pow(3),
            l.data.len()
        )));
    }
    if (0..3).any(|i| l.domain_max[i] <= l.domain_min[i]) {
        return Err(err("DOMAIN_MAX must exceed DOMAIN_MIN".into()));
    }
    Ok(l)
}

/// Lattice cell and fractional position of one input channel.
fn axis(l: &Lut3d, i: usize, c: f32) -> (usize, f32) {
    let n = l.size;
    let s = (n - 1) as f32;
    let t = ((c - l.domain_min[i]) / (l.domain_max[i] - l.domain_min[i])).clamp(0.0, 1.0) * s;
    // `t` is non-negative (or NaN), so truncation equals `floor` here.
    let b = (t as usize).min(n - 2);
    (b, t - b as f32)
}

/// Tetrahedral interpolation lookup.
pub fn sample(l: &Lut3d, c: [f32; 3]) -> [f32; 3] {
    let a = [axis(l, 0, c[0]), axis(l, 1, c[1]), axis(l, 2, c[2])];
    tetra(l, a.map(|v| v.0), a.map(|v| v.1))
}

fn tetra(l: &Lut3d, base: [usize; 3], f: [f32; 3]) -> [f32; 3] {
    let n = l.size;
    let at = |dr: usize, dg: usize, db: usize| {
        l.data[(base[2] + db) * n * n + (base[1] + dg) * n + base[0] + dr]
    };
    let (fr, fg, fb) = (f[0], f[1], f[2]);
    let c000 = at(0, 0, 0);
    let c111 = at(1, 1, 1);
    // Pick the tetrahedron by ordering of the fractional parts.
    let (w, a, b) = if fr > fg {
        if fg > fb {
            ([1.0 - fr, fr - fg, fg - fb, fb], at(1, 0, 0), at(1, 1, 0))
        } else if fr > fb {
            ([1.0 - fr, fr - fb, fb - fg, fg], at(1, 0, 0), at(1, 0, 1))
        } else {
            ([1.0 - fb, fb - fr, fr - fg, fg], at(0, 0, 1), at(1, 0, 1))
        }
    } else if fb > fg {
        ([1.0 - fb, fb - fg, fg - fr, fr], at(0, 0, 1), at(0, 1, 1))
    } else if fb > fr {
        ([1.0 - fg, fg - fb, fb - fr, fr], at(0, 1, 0), at(0, 1, 1))
    } else {
        ([1.0 - fg, fg - fr, fr - fb, fb], at(0, 1, 0), at(1, 1, 0))
    };
    [0, 1, 2].map(|k| w[0] * c000[k] + w[1] * a[k] + w[2] * b[k] + w[3] * c111[k])
}

pub fn apply(l: &Lut3d, img: &mut ImageF) {
    // Per-channel lattice positions of every 8-bit level, computed with the
    // same arithmetic as `sample`; other values are computed on the fly.
    let tables: [Vec<(usize, f32)>; 3] =
        std::array::from_fn(|i| U8_LEVELS.iter().map(|&v| axis(l, i, v)).collect());
    for p in &mut img.px {
        let a: [(usize, f32); 3] = std::array::from_fn(|i| match u8_level(p[i]) {
            Some(k) => tables[i][k as usize],
            None => axis(l, i, p[i]),
        });
        let o = tetra(l, a.map(|v| v.0), a.map(|v| v.1));
        p[0] = o[0];
        p[1] = o[1];
        p[2] = o[2];
    }
}

#[derive(Debug, Serialize)]
pub struct CubeCheck {
    pub size: usize,
    pub entries: usize,
    pub out_of_range: usize,
    pub max_identity_delta: f32,
}

pub fn inspect(l: &Lut3d) -> CubeCheck {
    let n = l.size;
    let s = (n - 1) as f32;
    let mut oor = 0;
    let mut maxd = 0.0f32;
    for (i, c) in l.data.iter().enumerate() {
        let id = [
            (i % n) as f32 / s,
            ((i / n) % n) as f32 / s,
            (i / (n * n)) as f32 / s,
        ];
        for k in 0..3 {
            if c[k] < l.domain_min[k] - 1e-4 || c[k] > l.domain_max[k] + 1e-4 {
                oor += 1;
            }
            maxd = maxd.max((c[k] - id[k]).abs());
        }
    }
    CubeCheck {
        size: n,
        entries: l.data.len(),
        out_of_range: oor,
        max_identity_delta: maxd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_grade_is_identity() {
        let l = generate(&Grade::default(), 17, "id").unwrap();
        let chk = inspect(&l);
        assert!(chk.max_identity_delta < 2e-3, "{}", chk.max_identity_delta);
        let o = sample(&l, [0.3, 0.6, 0.9]);
        assert!((o[0] - 0.3).abs() < 3e-3 && (o[2] - 0.9).abs() < 3e-3);
    }

    #[test]
    fn cube_roundtrip_and_validation() {
        let g = Grade {
            exposure: 0.5,
            saturation: 0.0,
            ..Default::default()
        };
        let l = generate(&g, 9, "t").unwrap();
        let back = parse_cube(&to_cube(&l), "t").unwrap();
        assert_eq!(back.size, 9);
        // Saturation 0 => grey output.
        let o = sample(&back, [0.8, 0.2, 0.1]);
        assert!((o[0] - o[1]).abs() < 1e-3 && (o[1] - o[2]).abs() < 1e-3);
        let truncated: String = to_cube(&l).lines().take(100).collect::<Vec<_>>().join("\n");
        assert!(parse_cube(&truncated, "t").is_err());
    }

    #[test]
    fn warm_white_balance_cools_image() {
        // A scene shot under 3200K looks orange; correcting adds blue.
        let m = white_balance_matrix(3200.0, 0.0);
        let o = mul_v(&m, [1.0, 1.0, 1.0]);
        assert!(o[2] > o[0], "{o:?}");
        let id = white_balance_matrix(6504.0, 0.0);
        let w = mul_v(&id, [0.5, 0.5, 0.5]);
        assert!(w.iter().all(|v| (v - 0.5).abs() < 0.01), "{w:?}");
    }
}
