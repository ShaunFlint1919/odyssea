//! Keyframed float/colour curves with several interpolation modes, plus
//! fixed-size lookup tables for branch-free sampling in hot loops.

use crate::error::{Result, VfxError};
use serde::{Deserialize, Serialize};

/// Interpolation mode between keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Interp {
    /// Piecewise linear.
    #[default]
    Linear,
    /// Hold previous key.
    Step,
    /// Smoothstep ease between keys (never overshoots).
    Smooth,
    /// Cubic Hermite with Catmull-Rom tangents (can overshoot).
    Cubic,
}

/// Scalar curve key as written in definition files.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct FloatKey {
    pub t: f32,
    pub v: f32,
}

/// A colour value: `[r,g,b,a]`, `[r,g,b]` or `"#rrggbb[aa]"`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ColorValue {
    Rgba([f32; 4]),
    Rgb([f32; 3]),
    Hex(String),
}

impl ColorValue {
    /// Convert to linear-agnostic RGBA floats.
    pub fn to_rgba(&self) -> Result<[f32; 4]> {
        match self {
            ColorValue::Rgba(c) => Ok(*c),
            ColorValue::Rgb(c) => Ok([c[0], c[1], c[2], 1.0]),
            ColorValue::Hex(s) => {
                let h = s.trim_start_matches('#');
                if !(h.len() == 6 || h.len() == 8) || !h.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(VfxError::Invalid(format!("bad hex colour '{s}'")));
                }
                let byte =
                    |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
                let a = if h.len() == 8 { byte(6) } else { 1.0 };
                Ok([byte(0), byte(2), byte(4), a])
            }
        }
    }
}

/// Colour curve key as written in definition files.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ColorKey {
    pub t: f32,
    pub c: ColorValue,
}

/// An N-channel keyframed curve.
#[derive(Clone, Debug)]
pub struct Curve<const N: usize> {
    ts: Vec<f32>,
    vs: Vec<[f32; N]>,
    interp: Interp,
}

impl<const N: usize> Curve<N> {
    /// Build a curve; keys must be finite with non-decreasing times.
    pub fn new(keys: Vec<(f32, [f32; N])>, interp: Interp) -> Result<Self> {
        if keys.is_empty() {
            return Err(VfxError::Invalid("curve has no keys".into()));
        }
        for w in keys.windows(2) {
            if w[1].0 < w[0].0 {
                return Err(VfxError::Invalid(format!(
                    "curve keys out of order: t={} after t={}",
                    w[1].0, w[0].0
                )));
            }
        }
        if keys
            .iter()
            .any(|(t, v)| !t.is_finite() || v.iter().any(|x| !x.is_finite()))
        {
            return Err(VfxError::Invalid("curve key is not finite".into()));
        }
        let (ts, vs) = keys.into_iter().unzip();
        Ok(Self { ts, vs, interp })
    }

    /// A curve that is `v` everywhere.
    pub fn constant(v: [f32; N]) -> Self {
        Self {
            ts: vec![0.0],
            vs: vec![v],
            interp: Interp::Linear,
        }
    }

    /// Key times.
    pub fn times(&self) -> &[f32] {
        &self.ts
    }

    fn tangent(&self, i: usize) -> [f32; N] {
        let n = self.ts.len();
        let (a, b) = if i == 0 {
            (0, 1)
        } else if i == n - 1 {
            (n - 2, n - 1)
        } else {
            (i - 1, i + 1)
        };
        let dt = (self.ts[b] - self.ts[a]).max(1e-6);
        std::array::from_fn(|c| (self.vs[b][c] - self.vs[a][c]) / dt)
    }

    /// Evaluate at `t` (clamped to the key range).
    pub fn eval(&self, t: f32) -> [f32; N] {
        let n = self.ts.len();
        if n == 1 || t <= self.ts[0] {
            return self.vs[0];
        }
        if t >= self.ts[n - 1] {
            return self.vs[n - 1];
        }
        let i = (self.ts.partition_point(|&k| k <= t) - 1).min(n - 2);
        let (t0, t1) = (self.ts[i], self.ts[i + 1]);
        let span = t1 - t0;
        if span <= 0.0 {
            return self.vs[i + 1];
        }
        let u = (t - t0) / span;
        let (a, b) = (self.vs[i], self.vs[i + 1]);
        match self.interp {
            Interp::Step => a,
            Interp::Linear => std::array::from_fn(|c| a[c] + (b[c] - a[c]) * u),
            Interp::Smooth => {
                let s = u * u * (3.0 - 2.0 * u);
                std::array::from_fn(|c| a[c] + (b[c] - a[c]) * s)
            }
            Interp::Cubic => {
                let (m0, m1) = (self.tangent(i), self.tangent(i + 1));
                let (u2, u3) = (u * u, u * u * u);
                let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
                let h10 = u3 - 2.0 * u2 + u;
                let h01 = -2.0 * u3 + 3.0 * u2;
                let h11 = u3 - u2;
                std::array::from_fn(|c| {
                    h00 * a[c] + h10 * span * m0[c] + h01 * b[c] + h11 * span * m1[c]
                })
            }
        }
    }

    /// Bake `n >= 2` evenly spaced samples over `[0,1]` into a LUT.
    pub fn bake(&self, n: usize) -> Lut<N> {
        let n = n.max(2);
        let data = (0..n)
            .map(|i| self.eval(i as f32 / (n - 1) as f32))
            .collect();
        Lut {
            data,
            scale: (n - 1) as f32,
        }
    }
}

/// Build a scalar curve from definition keys (empty → constant `default`).
pub fn float_curve(keys: &[FloatKey], interp: Interp, default: f32) -> Result<Curve<1>> {
    if keys.is_empty() {
        return Ok(Curve::constant([default]));
    }
    Curve::new(keys.iter().map(|k| (k.t, [k.v])).collect(), interp)
}

/// Build a colour curve from definition keys (empty → constant `default`).
pub fn color_curve(keys: &[ColorKey], interp: Interp, default: [f32; 4]) -> Result<Curve<4>> {
    if keys.is_empty() {
        return Ok(Curve::constant(default));
    }
    let mut out = Vec::with_capacity(keys.len());
    for k in keys {
        out.push((k.t, k.c.to_rgba()?));
    }
    Curve::new(out, interp)
}

/// Uniformly sampled lookup table over `[0,1]` with linear filtering.
#[derive(Clone, Debug)]
pub struct Lut<const N: usize> {
    data: Vec<[f32; N]>,
    scale: f32,
}

impl<const N: usize> Lut<N> {
    /// Filtered lookup; `t` is clamped to `[0,1]`.
    #[inline]
    pub fn sample(&self, t: f32) -> [f32; N] {
        let x = t.clamp(0.0, 1.0) * self.scale;
        let i = (x as usize).min(self.data.len() - 2);
        let f = x - i as f32;
        let (a, b) = (self.data[i], self.data[i + 1]);
        std::array::from_fn(|c| a[c] + (b[c] - a[c]) * f)
    }

    /// Raw samples.
    pub fn samples(&self) -> &[[f32; N]] {
        &self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_step_smooth_eval() {
        let keys = vec![(0.0, [0.0]), (1.0, [10.0])];
        let lin = Curve::new(keys.clone(), Interp::Linear).unwrap();
        assert!((lin.eval(0.25)[0] - 2.5).abs() < 1e-5);
        let st = Curve::new(keys.clone(), Interp::Step).unwrap();
        assert_eq!(st.eval(0.99)[0], 0.0);
        let sm = Curve::new(keys, Interp::Smooth).unwrap();
        assert!((sm.eval(0.5)[0] - 5.0).abs() < 1e-5);
        assert!(sm.eval(0.1)[0] < 1.0);
    }

    #[test]
    fn cubic_overshoots_and_lut_matches() {
        let c = Curve::new(
            vec![(0.0, [0.0]), (0.5, [1.0]), (0.6, [1.0]), (1.0, [0.0])],
            Interp::Cubic,
        )
        .unwrap();
        let lut = c.bake(1024);
        let peak = lut.samples().iter().map(|v| v[0]).fold(f32::MIN, f32::max);
        assert!(peak > 1.0, "cubic should overshoot, peak {peak}");
        for k in 0..=20 {
            let t = k as f32 / 20.0;
            assert!((lut.sample(t)[0] - c.eval(t)[0]).abs() < 5e-3);
        }
    }

    #[test]
    fn rejects_unordered_and_parses_hex() {
        assert!(Curve::new(vec![(0.5, [0.0]), (0.1, [1.0])], Interp::Linear).is_err());
        let c = ColorValue::Hex("#ff800080".into()).to_rgba().unwrap();
        assert!((c[1] - 128.0 / 255.0).abs() < 1e-6 && (c[3] - 128.0 / 255.0).abs() < 1e-6);
        assert!(ColorValue::Hex("#zz".into()).to_rgba().is_err());
    }
}
