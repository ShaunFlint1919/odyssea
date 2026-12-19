//! Easing library (Penner set, cubic-bezier, spring, steps), LUT baking,
//! LUT verification and ASCII/SVG plotting.

use crate::common::{parse_err, AnimError, Result};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    Quad,
    Cubic,
    Quart,
    Quint,
    Sine,
    Expo,
    Circ,
    Back,
    Elastic,
    Bounce,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    In,
    Out,
    InOut,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Easing {
    Linear,
    Penner(Family, Mode),
    CubicBezier(f64, f64, f64, f64),
    /// stiffness, damping, mass
    Spring(f64, f64, f64),
    Steps(u32),
}

const FAMILIES: [(&str, Family); 10] = [
    ("quad", Family::Quad),
    ("cubic", Family::Cubic),
    ("quart", Family::Quart),
    ("quint", Family::Quint),
    ("sine", Family::Sine),
    ("expo", Family::Expo),
    ("circ", Family::Circ),
    ("back", Family::Back),
    ("elastic", Family::Elastic),
    ("bounce", Family::Bounce),
];

/// All named easings (parametric ones shown with defaults).
pub fn names() -> Vec<String> {
    let mut v = vec!["linear".to_string()];
    for (n, _) in FAMILIES {
        for m in ["in", "out", "in-out"] {
            v.push(format!("{m}-{n}"));
        }
    }
    v.push("cubic-bezier(0.25,0.1,0.25,1)".into());
    v.push("spring(170,26,1)".into());
    v.push("steps(4)".into());
    v
}

fn args(s: &str, prefix: &str, n: usize) -> Result<Vec<f64>> {
    let inner = s
        .strip_prefix(prefix)
        .and_then(|r| r.strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'))
        .ok_or_else(|| parse_err("easing", format!("expected {prefix}(...), got '{s}'")))?;
    let v: Vec<f64> = inner
        .split(',')
        .map(|p| p.trim().parse::<f64>().map_err(|e| parse_err("easing", e)))
        .collect::<Result<_>>()?;
    if v.len() != n {
        return Err(parse_err("easing", format!("{prefix} takes {n} arguments")));
    }
    Ok(v)
}

impl Easing {
    pub fn parse(s: &str) -> Result<Easing> {
        let s = s.trim().to_ascii_lowercase();
        if s == "linear" {
            return Ok(Easing::Linear);
        }
        if s.starts_with("cubic-bezier") {
            let a = args(&s, "cubic-bezier", 4)?;
            if !(0.0..=1.0).contains(&a[0]) || !(0.0..=1.0).contains(&a[2]) {
                return Err(AnimError::Invalid(
                    "cubic-bezier x1/x2 must be in [0,1]".into(),
                ));
            }
            return Ok(Easing::CubicBezier(a[0], a[1], a[2], a[3]));
        }
        if s.starts_with("spring") {
            if s == "spring" {
                return Ok(Easing::Spring(170.0, 26.0, 1.0));
            }
            let a = args(&s, "spring", 3)?;
            if a.iter().any(|v| !(*v > 0.0)) {
                return Err(AnimError::Invalid("spring parameters must be > 0".into()));
            }
            return Ok(Easing::Spring(a[0], a[1], a[2]));
        }
        if s.starts_with("steps") {
            let a = args(&s, "steps", 1)?;
            if a[0] < 1.0 {
                return Err(AnimError::Invalid("steps needs n >= 1".into()));
            }
            return Ok(Easing::Steps(a[0] as u32));
        }
        let (mode, fam) = if let Some(r) = s.strip_prefix("in-out-") {
            (Mode::InOut, r)
        } else if let Some(r) = s.strip_prefix("in-") {
            (Mode::In, r)
        } else if let Some(r) = s.strip_prefix("out-") {
            (Mode::Out, r)
        } else {
            return Err(parse_err(
                "easing",
                format!("unknown easing '{s}' (see `list`)"),
            ));
        };
        FAMILIES
            .iter()
            .find(|(n, _)| *n == fam)
            .map(|&(_, f)| Easing::Penner(f, mode))
            .ok_or_else(|| parse_err("easing", format!("unknown easing family '{fam}'")))
    }

    /// Evaluate at normalized time t in [0, 1].
    pub fn eval(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match *self {
            Easing::Linear => t,
            Easing::Penner(f, Mode::In) => ease_in(f, t),
            Easing::Penner(f, Mode::Out) => 1.0 - ease_in(f, 1.0 - t),
            Easing::Penner(f, Mode::InOut) => {
                if t < 0.5 {
                    0.5 * ease_in(f, 2.0 * t)
                } else {
                    1.0 - 0.5 * ease_in(f, 2.0 - 2.0 * t)
                }
            }
            Easing::CubicBezier(x1, y1, x2, y2) => bezier(x1, y1, x2, y2, t),
            Easing::Spring(k, c, m) => spring(k, c, m, t),
            Easing::Steps(n) => ((t * n as f64).floor() / n as f64).min(1.0),
        }
    }
}

fn ease_in(f: Family, t: f64) -> f64 {
    match f {
        Family::Quad => t * t,
        Family::Cubic => t * t * t,
        Family::Quart => t.powi(4),
        Family::Quint => t.powi(5),
        Family::Sine => 1.0 - (t * PI * 0.5).cos(),
        Family::Expo => {
            if t <= 0.0 {
                0.0
            } else {
                2f64.powf(10.0 * t - 10.0)
            }
        }
        Family::Circ => 1.0 - (1.0 - t * t).max(0.0).sqrt(),
        Family::Back => {
            let c1 = 1.70158;
            (c1 + 1.0) * t * t * t - c1 * t * t
        }
        Family::Elastic => {
            if t <= 0.0 || t >= 1.0 {
                t
            } else {
                -(2f64.powf(10.0 * t - 10.0)) * ((t * 10.0 - 10.75) * (2.0 * PI / 3.0)).sin()
            }
        }
        Family::Bounce => 1.0 - bounce_out(1.0 - t),
    }
}

fn bounce_out(t: f64) -> f64 {
    let (n1, d1) = (7.5625, 2.75);
    if t < 1.0 / d1 {
        n1 * t * t
    } else if t < 2.0 / d1 {
        let t = t - 1.5 / d1;
        n1 * t * t + 0.75
    } else if t < 2.5 / d1 {
        let t = t - 2.25 / d1;
        n1 * t * t + 0.9375
    } else {
        let t = t - 2.625 / d1;
        n1 * t * t + 0.984375
    }
}

fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let curve = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let deriv = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * a + 6.0 * u * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    // Newton first, bisection fallback (x(s) is monotonic for x1,x2 in [0,1]).
    let mut s = x;
    for _ in 0..8 {
        let err = curve(x1, x2, s) - x;
        if err.abs() < 1e-10 {
            return curve(y1, y2, s);
        }
        let d = deriv(x1, x2, s);
        if d.abs() < 1e-9 {
            break;
        }
        s = (s - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        s = 0.5 * (lo + hi);
        if curve(x1, x2, s) < x {
            lo = s;
        } else {
            hi = s;
        }
    }
    curve(y1, y2, s)
}

/// Damped spring from 0 to 1 (zero initial velocity), time-normalized so
/// t = 1 is where the response settles within 0.1%.
fn spring(k: f64, c: f64, m: f64, t: f64) -> f64 {
    if t >= 1.0 {
        return 1.0;
    }
    let w0 = (k / m).sqrt();
    let zeta = c / (2.0 * (k * m).sqrt());
    let decay = if zeta < 1.0 {
        zeta * w0
    } else {
        w0 * (zeta - (zeta * zeta - 1.0).sqrt())
    };
    let settle = (1000.0f64).ln() / decay.max(1e-6)
        + if zeta >= 1.0 {
            1.0 / decay.max(1e-6)
        } else {
            0.0
        };
    let x = t * settle;
    if zeta < 1.0 {
        let wd = w0 * (1.0 - zeta * zeta).sqrt();
        1.0 - (-zeta * w0 * x).exp() * ((wd * x).cos() + (zeta * w0 / wd) * (wd * x).sin())
    } else if (zeta - 1.0).abs() < 1e-9 {
        1.0 - (-w0 * x).exp() * (1.0 + w0 * x)
    } else {
        let s = (zeta * zeta - 1.0).sqrt();
        let (r1, r2) = (-w0 * (zeta - s), -w0 * (zeta + s));
        1.0 - (r2 * (r1 * x).exp() - r1 * (r2 * x).exp()) / (r2 - r1)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lut {
    pub easing: String,
    pub samples: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurveStats {
    pub min: f64,
    pub max: f64,
    pub overshoot: bool,
    pub monotonic: bool,
}

pub fn bake(name: &str, e: &Easing, n: usize) -> Lut {
    let n = n.max(2);
    let samples = (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            [t, e.eval(t)]
        })
        .collect();
    Lut {
        easing: name.to_string(),
        samples,
    }
}

pub fn stats(lut: &Lut) -> CurveStats {
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    for s in &lut.samples {
        min = min.min(s[1]);
        max = max.max(s[1]);
    }
    CurveStats {
        min,
        max,
        overshoot: min < -1e-9 || max > 1.0 + 1e-9,
        monotonic: lut.samples.windows(2).all(|w| w[1][1] >= w[0][1] - 1e-12),
    }
}

/// Max abs difference between a stored LUT and the easing it names.
pub fn verify(lut: &Lut) -> Result<(f64, f64)> {
    let e = Easing::parse(&lut.easing)?;
    let mut worst = (0.0f64, 0.0);
    for s in &lut.samples {
        let d = (e.eval(s[0]) - s[1]).abs();
        if !d.is_finite() || d > worst.0 {
            worst = (if d.is_finite() { d } else { f64::INFINITY }, s[0]);
        }
    }
    Ok(worst)
}

pub fn to_csv(lut: &Lut) -> String {
    let mut s = String::from("t,value\n");
    for p in &lut.samples {
        let _ = writeln!(s, "{:.6},{:.6}", p[0], p[1]);
    }
    s
}

pub fn ascii_plot(e: &Easing, width: usize, height: usize) -> String {
    let (w, h) = (width.max(8), height.max(4));
    let vals: Vec<f64> = (0..w).map(|i| e.eval(i as f64 / (w - 1) as f64)).collect();
    let lo = vals.iter().copied().fold(0.0, f64::min);
    let hi = vals.iter().copied().fold(1.0, f64::max);
    let mut grid = vec![vec![' '; w]; h];
    let row = |v: f64| (((hi - v) / (hi - lo)) * (h - 1) as f64).round() as usize;
    for c in [0.0, 1.0] {
        let r = row(c);
        for x in grid[r].iter_mut() {
            *x = '.';
        }
    }
    for (i, &v) in vals.iter().enumerate() {
        grid[row(v).min(h - 1)][i] = '*';
    }
    let mut out = String::new();
    for (r, line) in grid.iter().enumerate() {
        let label = hi - (hi - lo) * r as f64 / (h - 1) as f64;
        let _ = writeln!(out, "{label:>6.2} |{}", line.iter().collect::<String>());
    }
    let _ = writeln!(out, "       +{}", "-".repeat(w));
    out
}

pub fn svg_plot(name: &str, e: &Easing, size: f64) -> String {
    let n = 200;
    let vals: Vec<f64> = (0..=n).map(|i| e.eval(i as f64 / n as f64)).collect();
    let lo = vals.iter().copied().fold(0.0, f64::min);
    let hi = vals.iter().copied().fold(1.0, f64::max);
    let pad = 30.0;
    let map = |t: f64, v: f64| (pad + t * size, pad + (hi - v) / (hi - lo) * size);
    let pts: Vec<String> = vals
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let (x, y) = map(i as f64 / n as f64, v);
            format!("{x:.2},{y:.2}")
        })
        .collect();
    let (x0, y0) = map(0.0, 0.0);
    let (x1, y1) = map(1.0, 1.0);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{w}\" viewBox=\"0 0 {w} {w}\">\n\
<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n\
<line x1=\"{x0}\" y1=\"{y0}\" x2=\"{x1}\" y2=\"{y0}\" stroke=\"#bbb\"/>\n\
<line x1=\"{x0}\" y1=\"{y1}\" x2=\"{x1}\" y2=\"{y1}\" stroke=\"#bbb\" stroke-dasharray=\"4\"/>\n\
<line x1=\"{x0}\" y1=\"{pad}\" x2=\"{x0}\" y2=\"{b}\" stroke=\"#bbb\"/>\n\
<polyline fill=\"none\" stroke=\"#2a6fdb\" stroke-width=\"2\" points=\"{pts}\"/>\n\
<text x=\"{pad}\" y=\"18\" font-family=\"monospace\" font-size=\"12\">{name}</text>\n</svg>\n",
        w = size + 2.0 * pad,
        b = pad + size,
        pts = pts.join(" "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_named_easings_hit_endpoints() {
        for n in names() {
            let e = Easing::parse(&n).unwrap();
            assert!(e.eval(0.0).abs() < 1e-3, "{n} f(0)={}", e.eval(0.0));
            assert!((e.eval(1.0) - 1.0).abs() < 1e-9, "{n} f(1)={}", e.eval(1.0));
        }
    }

    #[test]
    fn known_values() {
        let q = Easing::parse("in-out-quad").unwrap();
        assert!((q.eval(0.25) - 0.125).abs() < 1e-12);
        assert!((q.eval(0.5) - 0.5).abs() < 1e-12);
        // cubic-bezier(0,0,1,1) is linear.
        let b = Easing::parse("cubic-bezier(0,0,1,1)").unwrap();
        assert!((b.eval(0.3) - 0.3).abs() < 1e-6);
        // Back overshoots below zero; underdamped spring overshoots above one.
        assert!(stats(&bake("in-back", &Easing::parse("in-back").unwrap(), 101)).overshoot);
        assert!(stats(&bake("s", &Easing::parse("spring(170,8,1)").unwrap(), 201)).max > 1.0);
    }

    #[test]
    fn verify_detects_tampering() {
        let e = Easing::parse("out-bounce").unwrap();
        let mut lut = bake("out-bounce", &e, 33);
        assert!(verify(&lut).unwrap().0 < 1e-12);
        lut.samples[10][1] += 0.1;
        assert!(verify(&lut).unwrap().0 > 0.09);
        assert!(Easing::parse("cubic-bezier(1.5,0,0,1)").is_err());
        assert!(Easing::parse("wobble").is_err());
    }
}
