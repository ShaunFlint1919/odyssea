//! Shared building blocks: small vector types, an OBJ loader/writer, a seeded
//! RNG, config loading, state hashing and the exit-code convention.

use serde::de::DeserializeOwned;
use std::fmt;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};
use std::path::Path;
use std::process::ExitCode;

/// Errors produced by library code.
#[derive(Debug, thiserror::Error)]
pub enum PhysError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {context}: {message}")]
    Parse { context: String, message: String },
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, PhysError>;

/// Exit code convention shared by every tool: 0 ok, 1 check failed, 2 usage/IO/parse error.
pub fn exit_with<E: fmt::Display>(result: std::result::Result<bool, E>) -> ExitCode {
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

pub fn read_file(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| PhysError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Loads a JSON or TOML document, chosen by file extension (default JSON).
pub fn load_config<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_file(path)?;
    let ctx = path.display().to_string();
    let is_toml = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    if is_toml {
        toml::from_str(&text).map_err(|e| PhysError::Parse {
            context: ctx,
            message: e.to_string(),
        })
    } else {
        serde_json::from_str(&text).map_err(|e| PhysError::Parse {
            context: ctx,
            message: e.to_string(),
        })
    }
}

// ---------------------------------------------------------------- vectors

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y
    }
    /// 2D cross product (z component).
    pub fn cross(self, o: Self) -> f64 {
        self.x * o.y - self.y * o.x
    }
    /// Cross of scalar (angular velocity) with vector: w x r.
    pub fn cross_sv(s: f64, v: Self) -> Self {
        Self::new(-s * v.y, s * v.x)
    }
    pub fn len(self) -> f64 {
        self.dot(self).sqrt()
    }
    pub fn perp(self) -> Self {
        Self::new(-self.y, self.x)
    }
    pub fn normalized(self) -> Self {
        let l = self.len();
        if l > 1e-12 {
            self / l
        } else {
            Self::new(1.0, 0.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    pub fn splat(v: f64) -> Self {
        Self::new(v, v, v)
    }
    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f64 {
        self.dot(self).sqrt()
    }
    pub fn normalized(self) -> Self {
        let l = self.len();
        if l > 1e-15 {
            self / l
        } else {
            Self::ZERO
        }
    }
    pub fn min(self, o: Self) -> Self {
        Self::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }
    pub fn max(self, o: Self) -> Self {
        Self::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
    pub fn get(self, axis: usize) -> f64 {
        match axis {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }
    pub fn set(&mut self, axis: usize, v: f64) {
        match axis {
            0 => self.x = v,
            1 => self.y = v,
            _ => self.z = v,
        }
    }
    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
}

macro_rules! impl_ops {
    ($t:ident, $($f:ident),+) => {
        impl Add for $t { type Output = $t; fn add(self, o: $t) -> $t { $t { $($f: self.$f + o.$f),+ } } }
        impl Sub for $t { type Output = $t; fn sub(self, o: $t) -> $t { $t { $($f: self.$f - o.$f),+ } } }
        impl Mul<f64> for $t { type Output = $t; fn mul(self, s: f64) -> $t { $t { $($f: self.$f * s),+ } } }
        impl Div<f64> for $t { type Output = $t; fn div(self, s: f64) -> $t { $t { $($f: self.$f / s),+ } } }
        impl Neg for $t { type Output = $t; fn neg(self) -> $t { $t { $($f: -self.$f),+ } } }
        impl AddAssign for $t { fn add_assign(&mut self, o: $t) { $(self.$f += o.$f;)+ } }
        impl SubAssign for $t { fn sub_assign(&mut self, o: $t) { $(self.$f -= o.$f;)+ } }
    };
}
impl_ops!(Vec2, x, y);
impl_ops!(Vec3, x, y, z);

// ---------------------------------------------------------------- mesh / OBJ

/// Triangle mesh. Polygons are fan-triangulated on load.
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub verts: Vec<Vec3>,
    pub tris: Vec<[usize; 3]>,
}

impl Mesh {
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let mut lo = Vec3::splat(f64::INFINITY);
        let mut hi = Vec3::splat(f64::NEG_INFINITY);
        for &v in &self.verts {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        (lo, hi)
    }

    /// Signed volume via tetrahedra from the origin (positive for outward CCW winding).
    pub fn signed_volume(&self) -> f64 {
        self.tris
            .iter()
            .map(|t| {
                let (a, b, c) = (self.verts[t[0]], self.verts[t[1]], self.verts[t[2]]);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    /// Number of undirected edges not shared by exactly two triangles with opposite winding.
    pub fn open_edges(&self) -> usize {
        let mut edges: Vec<(usize, usize)> = Vec::with_capacity(self.tris.len() * 3);
        for t in &self.tris {
            for i in 0..3 {
                edges.push((t[i], t[(i + 1) % 3]));
            }
        }
        edges.sort_unstable();
        edges
            .iter()
            .filter(|&&(a, b)| edges.binary_search(&(b, a)).is_err())
            .count()
    }

    pub fn to_obj(&self, name: &str) -> String {
        let mut s = format!("# generated by gdt-physics\no {name}\n");
        write_obj_body(&mut s, self, 0);
        s
    }
}

/// Appends `v`/`f` lines for `mesh`, offsetting face indices by `base` (0-based count of verts written before).
pub fn write_obj_body(out: &mut String, mesh: &Mesh, base: usize) {
    use std::fmt::Write;
    for v in &mesh.verts {
        let _ = writeln!(out, "v {:.6} {:.6} {:.6}", v.x, v.y, v.z);
    }
    for t in &mesh.tris {
        let _ = writeln!(
            out,
            "f {} {} {}",
            t[0] + base + 1,
            t[1] + base + 1,
            t[2] + base + 1
        );
    }
}

pub fn parse_obj(text: &str, context: &str) -> Result<Mesh> {
    let mut mesh = Mesh::default();
    let err = |line: usize, msg: &str| PhysError::Parse {
        context: format!("{context}:{line}"),
        message: msg.to_string(),
    };
    let mut poly: Vec<usize> = Vec::with_capacity(8);
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let mut it = line.split_whitespace();
        match it.next() {
            Some("v") => {
                let mut c = [0.0; 3];
                for slot in &mut c {
                    *slot = it
                        .next()
                        .ok_or_else(|| err(ln + 1, "vertex needs 3 coordinates"))?
                        .parse()
                        .map_err(|_| err(ln + 1, "bad vertex coordinate"))?;
                }
                if c.iter().any(|v: &f64| !v.is_finite()) {
                    return Err(err(ln + 1, "non-finite vertex coordinate"));
                }
                mesh.verts.push(Vec3::new(c[0], c[1], c[2]));
            }
            Some("f") => {
                poly.clear();
                for tok in it {
                    let idx_str = tok.split('/').next().unwrap_or("");
                    let idx: i64 = idx_str.parse().map_err(|_| err(ln + 1, "bad face index"))?;
                    let n = mesh.verts.len() as i64;
                    let resolved = if idx < 0 { n + idx } else { idx - 1 };
                    if resolved < 0 || resolved >= n {
                        return Err(err(ln + 1, "face index out of range"));
                    }
                    poly.push(resolved as usize);
                }
                if poly.len() < 3 {
                    return Err(err(ln + 1, "face needs at least 3 vertices"));
                }
                for i in 1..poly.len() - 1 {
                    mesh.tris.push([poly[0], poly[i], poly[i + 1]]);
                }
            }
            _ => {}
        }
    }
    if mesh.verts.is_empty() {
        return Err(err(0, "no vertices"));
    }
    Ok(mesh)
}

pub fn load_obj(path: &Path) -> Result<Mesh> {
    parse_obj(&read_file(path)?, &path.display().to_string())
}

// ---------------------------------------------------------------- RNG & hashing

/// SplitMix64: tiny, fast, fully deterministic across platforms.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

/// FNV-1a 64-bit hasher over raw f64 bit patterns (bit-exact desync detection).
#[derive(Debug, Clone, Copy)]
pub struct Fnv64(pub u64);

impl Default for Fnv64 {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv64 {
    pub fn write_u64(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    pub fn write_f64(&mut self, v: f64) {
        // normalise -0.0 so that sign-of-zero noise is not reported as desync
        let v = if v == 0.0 { 0.0 } else { v };
        self.write_u64(v.to_bits());
    }
}

/// Severity-tagged diagnostic used by the validators.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

impl Diagnostic {
    pub fn new(severity: Severity, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match self.severity {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        write!(f, "{tag:>7} [{}] {}", self.code, self.message)
    }
}

/// Counts (errors, warnings).
pub fn tally(diags: &[Diagnostic]) -> (usize, usize) {
    let e = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let w = diags
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    (e, w)
}

/// Prints diagnostics (text or JSON with `details` attached) and returns pass/fail.
/// Fails on any error, or on any warning when `strict`.
pub fn print_diagnostics(
    title: &str,
    diags: &[Diagnostic],
    details: serde_json::Value,
    json: bool,
    strict: bool,
) -> bool {
    let (e, w) = tally(diags);
    let ok = e == 0 && !(strict && w > 0);
    if json {
        let v = serde_json::json!({
            "title": title, "errors": e, "warnings": w, "ok": ok,
            "diagnostics": diags, "details": details,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        println!("{title}");
        for d in diags {
            println!("{d}");
        }
        println!(
            "{e} error(s), {w} warning(s): {}",
            if ok { "OK" } else { "FAIL" }
        );
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_parses_quads_and_negative_indices() {
        let m = parse_obj("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf -4 -3 -2 -1\n", "t").unwrap();
        assert_eq!(m.tris.len(), 2);
        assert_eq!(m.tris[1], [0, 2, 3]);
    }

    #[test]
    fn obj_rejects_bad_index() {
        assert!(parse_obj("v 0 0 0\nf 1 2 3\n", "t").is_err());
    }

    #[test]
    fn rng_is_deterministic_and_in_range() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            let x = a.next_f64();
            assert_eq!(x, b.next_f64());
            assert!((0.0..1.0).contains(&x));
        }
    }

    #[test]
    fn vec3_cross_is_orthogonal() {
        let a = Vec3::new(1.0, 2.0, 3.0);
        let b = Vec3::new(-2.0, 0.5, 4.0);
        let c = a.cross(b);
        assert!(c.dot(a).abs() < 1e-12 && c.dot(b).abs() < 1e-12);
    }
}
