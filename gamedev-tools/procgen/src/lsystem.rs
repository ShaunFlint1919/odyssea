//! Stochastic L-systems with a 3D turtle; outputs SVG (x/y projection) and OBJ line sets.

use crate::rng::Rng;
use crate::text::{push_fixed, push_u64};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A rule successor: plain string or weighted alternatives.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum RuleDef {
    One(String),
    Many(Vec<Alt>),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Alt {
    #[serde(default = "one")]
    pub p: f64,
    pub s: String,
}
fn one() -> f64 {
    1.0
}

/// L-system definition.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LSystem {
    pub axiom: String,
    #[serde(default)]
    pub rules: BTreeMap<String, RuleDef>,
    #[serde(default = "deg")]
    pub angle: f64,
    #[serde(default = "iters")]
    pub iterations: usize,
    #[serde(default = "onef")]
    pub step: f64,
    /// Step multiplier applied by `!`.
    #[serde(default = "shrink")]
    pub step_scale: f64,
    /// Uniform random angle jitter in degrees.
    #[serde(default)]
    pub jitter: f64,
    /// Symbols that draw a segment when interpreted.
    #[serde(default = "draw")]
    pub draw: String,
}
fn deg() -> f64 {
    25.0
}
fn iters() -> usize {
    4
}
fn onef() -> f64 {
    1.0
}
fn shrink() -> f64 {
    0.8
}
fn draw() -> String {
    "FG".into()
}

/// Built-in presets.
pub fn preset(name: &str) -> Result<LSystem> {
    let toml_src = match name {
        "koch" => "axiom = \"F\"\nangle = 90.0\niterations = 4\n[rules]\nF = \"F+F-F-F+F\"\n",
        "dragon" => "axiom = \"FX\"\nangle = 90.0\niterations = 10\n[rules]\nX = \"X+YF+\"\nY = \"-FX-Y\"\n",
        "sierpinski" => "axiom = \"F-G-G\"\nangle = 120.0\niterations = 5\n[rules]\nF = \"F-G+F+G-F\"\nG = \"GG\"\n",
        "plant" => "axiom = \"X\"\nangle = 25.0\niterations = 5\njitter = 4.0\n[rules]\nF = \"FF\"\nX = [{ p = 0.6, s = \"F+[[X]-X]-F[-FX]+X\" }, { p = 0.4, s = \"F-[[X]+X]+F[+FX]-X\" }]\n",
        "bush" => "axiom = \"F\"\nangle = 22.5\niterations = 4\njitter = 3.0\n[rules]\nF = [{ p = 0.5, s = \"FF-[-F+F+F]+[+F-F-F]\" }, { p = 0.5, s = \"FF+[+F-F]-[-F+F+F]\" }]\n",
        "tree3d" => "axiom = \"A\"\nangle = 28.0\niterations = 6\nstep_scale = 0.75\njitter = 6.0\n[rules]\nA = [{ p = 0.7, s = \"F[&!A]/////[&!A]///////[&!A]\" }, { p = 0.3, s = \"F[&!A]///////[&!A]\" }]\nF = \"S/////F\"\nS = \"F\"\n",
        other => return Err(Error::Invalid(format!("unknown preset '{other}' (koch|dragon|sierpinski|plant|bush|tree3d)"))),
    };
    Ok(toml::from_str(toml_src)?)
}

fn bracket_problem(s: &str) -> Option<String> {
    let mut d = 0i32;
    for c in s.chars() {
        match c {
            '[' => d += 1,
            ']' => {
                d -= 1;
                if d < 0 {
                    return Some("']' without matching '['".into());
                }
            }
            _ => {}
        }
    }
    (d != 0).then(|| format!("{d} unclosed '['"))
}

/// Validate a definition (brackets, rule keys, probabilities).
pub fn validate(l: &LSystem) -> Vec<String> {
    let mut p = Vec::new();
    if let Some(e) = bracket_problem(&l.axiom) {
        p.push(format!("axiom: {e}"));
    }
    for (k, r) in &l.rules {
        if k.chars().count() != 1 {
            p.push(format!("rule key {k:?} must be a single symbol"));
        }
        let alts: Vec<(f64, &str)> = match r {
            RuleDef::One(s) => vec![(1.0, s)],
            RuleDef::Many(v) => v.iter().map(|a| (a.p, a.s.as_str())).collect(),
        };
        if alts.is_empty() {
            p.push(format!("rule {k}: no alternatives"));
        }
        if alts.iter().any(|a| a.0 <= 0.0) {
            p.push(format!("rule {k}: probabilities must be > 0"));
        }
        for (_, s) in alts {
            if let Some(e) = bracket_problem(s) {
                p.push(format!("rule {k} -> {s:?}: {e}"));
            }
        }
    }
    if l.step_scale <= 0.0 || !l.step.is_finite() || l.step <= 0.0 {
        p.push("step and step_scale must be > 0".into());
    }
    p
}

type Table = Vec<Option<(Vec<f64>, Vec<Vec<u8>>)>>;

fn table(l: &LSystem) -> Table {
    let mut t: Table = vec![None; 256];
    for (k, r) in &l.rules {
        let Some(&b) = k.as_bytes().first() else {
            continue;
        };
        let (w, s): (Vec<f64>, Vec<Vec<u8>>) = match r {
            RuleDef::One(s) => (vec![1.0], vec![s.as_bytes().to_vec()]),
            RuleDef::Many(v) => v.iter().map(|a| (a.p, a.s.as_bytes().to_vec())).unzip(),
        };
        t[b as usize] = Some((w, s));
    }
    t
}

/// Expand the axiom `iterations` times; errors if the string exceeds `max_len`.
pub fn expand(l: &LSystem, rng: &mut Rng, max_len: usize) -> Result<Vec<u8>> {
    let t = table(l);
    let mut cur = l.axiom.as_bytes().to_vec();
    let mut next = Vec::with_capacity(cur.len() * 4);
    for it in 0..l.iterations {
        next.clear();
        for &c in &cur {
            match &t[c as usize] {
                None => next.push(c),
                Some((w, s)) => {
                    let i = if s.len() == 1 {
                        0
                    } else {
                        rng.weighted(w).unwrap_or(0)
                    };
                    next.extend_from_slice(&s[i]);
                }
            }
            if next.len() > max_len {
                return Err(Error::Constraint(format!(
                    "string exceeded {max_len} symbols at iteration {}",
                    it + 1
                )));
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }
    Ok(cur)
}

/// Line segment with branch depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seg {
    pub a: [f64; 3],
    pub b: [f64; 3],
    pub depth: u16,
}

fn rot(a: &mut [f64; 3], b: &mut [f64; 3], ang: f64) {
    let (s, c) = ang.sin_cos();
    for i in 0..3 {
        let (x, y) = (a[i], b[i]);
        a[i] = x * c + y * s;
        b[i] = -x * s + y * c;
    }
}

/// Interpret symbols with a 3D turtle.
pub fn interpret(l: &LSystem, sym: &[u8], rng: &mut Rng) -> Vec<Seg> {
    #[derive(Clone, Copy)]
    struct T {
        p: [f64; 3],
        h: [f64; 3],
        l: [f64; 3],
        u: [f64; 3],
        step: f64,
        depth: u16,
    }
    let mut draw = [false; 256];
    for b in l.draw.bytes() {
        draw[b as usize] = true;
    }
    let base = l.angle.to_radians();
    let jit = l.jitter.to_radians();
    let mut t = T {
        p: [0.0; 3],
        h: [0.0, 1.0, 0.0],
        l: [-1.0, 0.0, 0.0],
        u: [0.0, 0.0, 1.0],
        step: l.step,
        depth: 0,
    };
    let mut stack = Vec::with_capacity(64);
    let mut segs = Vec::with_capacity(sym.len());
    for &c in sym {
        let mut ang = || {
            base + if jit > 0.0 {
                rng.range_f64(-jit, jit)
            } else {
                0.0
            }
        };
        match c {
            b'+' => rot(&mut t.h, &mut t.l, ang()),
            b'-' => rot(&mut t.h, &mut t.l, -ang()),
            b'&' => rot(&mut t.h, &mut t.u, ang()),
            b'^' => rot(&mut t.h, &mut t.u, -ang()),
            b'\\' => rot(&mut t.l, &mut t.u, ang()),
            b'/' => rot(&mut t.l, &mut t.u, -ang()),
            b'|' => rot(&mut t.h, &mut t.l, std::f64::consts::PI),
            b'!' => t.step *= l.step_scale,
            b'[' => {
                stack.push(t);
                t.depth += 1;
            }
            b']' => {
                if let Some(s) = stack.pop() {
                    t = s;
                }
            }
            b'f' => {
                for i in 0..3 {
                    t.p[i] += t.h[i] * t.step;
                }
            }
            _ if draw[c as usize] => {
                let a = t.p;
                for i in 0..3 {
                    t.p[i] += t.h[i] * t.step;
                }
                segs.push(Seg {
                    a,
                    b: t.p,
                    depth: t.depth,
                });
            }
            _ => {}
        }
    }
    segs
}

/// Axis-aligned bounds `(min, max)`.
pub fn bounds(segs: &[Seg]) -> ([f64; 3], [f64; 3]) {
    let mut mn = [f64::MAX; 3];
    let mut mx = [f64::MIN; 3];
    for s in segs {
        for p in [s.a, s.b] {
            for i in 0..3 {
                mn[i] = mn[i].min(p[i]);
                mx[i] = mx[i].max(p[i]);
            }
        }
    }
    if segs.is_empty() {
        ([0.0; 3], [0.0; 3])
    } else {
        (mn, mx)
    }
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
}

/// SVG of the x/y projection; connected runs are merged into paths per depth.
pub fn to_svg(segs: &[Seg], size: f64) -> String {
    let (mn, mx) = bounds(segs);
    let span = (mx[0] - mn[0]).max(mx[1] - mn[1]).max(1e-9);
    let k = (size - 20.0) / span;
    let tx = |p: [f64; 3]| (10.0 + (p[0] - mn[0]) * k, size - 10.0 - (p[1] - mn[1]) * k);
    let max_d = segs.iter().map(|s| s.depth).max().unwrap_or(0).max(1) as f64;
    let mut out = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" width=\"{size}\" height=\"{size}\">\n<rect width=\"100%\" height=\"100%\" fill=\"#f7f5ee\"/>\n");
    let mut i = 0;
    while i < segs.len() {
        let d = segs[i].depth;
        let f = d as f64 / max_d;
        let (r, g, b) = (
            (90.0 - 50.0 * f) as u8,
            (60.0 + 100.0 * f) as u8,
            (30.0 + 10.0 * f) as u8,
        );
        let wdt = (2.5 * (1.0 - f) + 0.5).max(0.5);
        let (x, y) = tx(segs[i].a);
        // Hand-rolled equivalent of
        // write!("<path ... stroke=\"rgb({r},{g},{b})\" stroke-width=\"{wdt:.2}\" ... d=\"M{x:.2} {y:.2}")
        // (push_fixed is byte-identical to `{:.2}`, and much faster).
        out.push_str("<path fill=\"none\" stroke=\"rgb(");
        push_u64(&mut out, r as u64);
        out.push(',');
        push_u64(&mut out, g as u64);
        out.push(',');
        push_u64(&mut out, b as u64);
        out.push_str(")\" stroke-width=\"");
        push_fixed(&mut out, wdt, 2);
        out.push_str("\" stroke-linecap=\"round\" d=\"M");
        push_fixed(&mut out, x, 2);
        out.push(' ');
        push_fixed(&mut out, y, 2);
        let mut last = segs[i].a;
        while i < segs.len() && segs[i].depth == d && close(segs[i].a, last) {
            let (x, y) = tx(segs[i].b);
            out.push_str(" L");
            push_fixed(&mut out, x, 2);
            out.push(' ');
            push_fixed(&mut out, y, 2);
            last = segs[i].b;
            i += 1;
        }
        out.push_str("\"/>\n");
    }
    out.push_str("</svg>\n");
    out
}

/// Wavefront OBJ with `l` line elements (vertices reused along connected runs).
pub fn to_obj(segs: &[Seg]) -> String {
    // Same text as writeln!("v {:.5} {:.5} {:.5}") / writeln!("l {} {}"),
    // built with the allocation-free formatters from `text`.
    let vertex = |out: &mut String, p: [f64; 3]| {
        out.push('v');
        for c in p {
            out.push(' ');
            push_fixed(out, c, 5);
        }
        out.push('\n');
    };
    let mut v = String::from("# pcg-lsystem\n");
    let mut l = String::new();
    let mut n = 0usize;
    let mut last: Option<[f64; 3]> = None;
    for s in segs {
        if last.is_none_or(|p| !close(p, s.a)) {
            n += 1;
            vertex(&mut v, s.a);
        }
        n += 1;
        vertex(&mut v, s.b);
        l.push_str("l ");
        push_u64(&mut l, (n - 1) as u64);
        l.push(' ');
        push_u64(&mut l, n as u64);
        l.push('\n');
        last = Some(s.b);
    }
    v.push_str(&l);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn koch_counts_and_determinism() {
        let k = preset("koch").unwrap();
        assert!(validate(&k).is_empty());
        let s = expand(&k, &mut Rng::new(1), 1 << 20).unwrap();
        let segs = interpret(&k, &s, &mut Rng::new(1));
        assert_eq!(segs.len(), 5usize.pow(4));
        let p = preset("plant").unwrap();
        let a = expand(&p, &mut Rng::new(3), 1 << 22).unwrap();
        let b = expand(&p, &mut Rng::new(3), 1 << 22).unwrap();
        assert_eq!(a, b);
        assert!(to_svg(&interpret(&p, &a, &mut Rng::new(3)), 400.0).starts_with("<svg"));
    }

    #[test]
    fn validation_and_limits() {
        let mut k = preset("koch").unwrap();
        k.rules.insert("G".into(), RuleDef::One("F[+G".into()));
        k.axiom = "F]".into();
        assert_eq!(validate(&k).len(), 2);
        let mut d = preset("dragon").unwrap();
        d.iterations = 30;
        assert!(matches!(
            expand(&d, &mut Rng::new(0), 10_000),
            Err(Error::Constraint(_))
        ));
        let segs = interpret(&preset("tree3d").unwrap(), b"F[&F]", &mut Rng::new(0));
        let obj = to_obj(&segs);
        assert_eq!(obj.lines().filter(|l| l.starts_with("l ")).count(), 2);
        assert_eq!(
            obj.lines().filter(|l| l.starts_with("v ")).count(),
            3,
            "branch reuses the shared vertex"
        );
    }
}
