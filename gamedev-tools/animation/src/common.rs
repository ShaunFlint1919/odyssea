//! Shared math (vec3/quat), deterministic RNG, error type and lint reports.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Add, Mul, Neg, Sub};
use std::path::Path;

/// Library error type. Binaries map every variant to exit code 2.
#[derive(Debug, thiserror::Error)]
pub enum AnimError {
    #[error("io error on {path}")]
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

pub type Result<T> = std::result::Result<T, AnimError>;

pub fn parse_err(context: impl Into<String>, message: impl fmt::Display) -> AnimError {
    AnimError::Parse {
        context: context.into(),
        message: message.to_string(),
    }
}

/// Read a whole file to a string with a path-carrying error.
pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| AnimError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Write a file, creating parent directories as needed.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    let io = |source| AnimError::Io {
        path: path.display().to_string(),
        source,
    };
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
    }
    std::fs::write(path, text).map_err(io)
}

/// Deserialize JSON or TOML depending on file extension.
pub fn load_structured<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_text(path)?;
    let ctx = path.display().to_string();
    match path.extension().and_then(|e| e.to_str()) {
        Some("toml") => toml::from_str(&text).map_err(|e| parse_err(ctx, e)),
        _ => serde_json::from_str(&text).map_err(|e| parse_err(ctx, e)),
    }
}

pub fn to_json_pretty<T: Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

// ---------------------------------------------------------------- math

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "[f64; 3]", into = "[f64; 3]")]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl From<[f64; 3]> for Vec3 {
    fn from(a: [f64; 3]) -> Self {
        Vec3::new(a[0], a[1], a[2])
    }
}
impl From<Vec3> for [f64; 3] {
    fn from(v: Vec3) -> Self {
        [v.x, v.y, v.z]
    }
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Vec3 { x, y, z }
    }
    pub fn dot(self, o: Vec3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }
    pub fn distance(self, o: Vec3) -> f64 {
        (self - o).length()
    }
    pub fn normalized(self) -> Vec3 {
        let l = self.length();
        if l > 1e-12 {
            self * (1.0 / l)
        } else {
            Vec3::ZERO
        }
    }
    pub fn lerp(self, o: Vec3, t: f64) -> Vec3 {
        self + (o - self) * t
    }
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
    /// Horizontal (XZ plane) component, Y-up convention.
    pub fn horizontal(self) -> Vec3 {
        Vec3::new(self.x, 0.0, self.z)
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f64> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f64) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

/// Unit quaternion (w, x, y, z).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub w: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Default for Quat {
    fn default() -> Self {
        Quat::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Quat = Quat {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub fn from_axis_angle(axis: Vec3, angle_rad: f64) -> Quat {
        let a = axis.normalized();
        let (s, c) = (angle_rad * 0.5).sin_cos();
        Quat {
            w: c,
            x: a.x * s,
            y: a.y * s,
            z: a.z * s,
        }
    }
    /// Shortest-arc rotation taking direction `from` onto direction `to`.
    pub fn from_to(from: Vec3, to: Vec3) -> Quat {
        let f = from.normalized();
        let t = to.normalized();
        let d = f.dot(t).clamp(-1.0, 1.0);
        if d > 1.0 - 1e-12 {
            return Quat::IDENTITY;
        }
        if d < -1.0 + 1e-12 {
            let mut axis = Vec3::new(1.0, 0.0, 0.0).cross(f);
            if axis.length() < 1e-6 {
                axis = Vec3::new(0.0, 1.0, 0.0).cross(f);
            }
            return Quat::from_axis_angle(axis, std::f64::consts::PI);
        }
        Quat::from_axis_angle(f.cross(t), d.acos())
    }
    pub fn compose(self, o: Quat) -> Quat {
        Quat {
            w: self.w * o.w - self.x * o.x - self.y * o.y - self.z * o.z,
            x: self.w * o.x + self.x * o.w + self.y * o.z - self.z * o.y,
            y: self.w * o.y - self.x * o.z + self.y * o.w + self.z * o.x,
            z: self.w * o.z + self.x * o.y - self.y * o.x + self.z * o.w,
        }
    }
    pub fn conjugate(self) -> Quat {
        Quat {
            w: self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }
    pub fn normalized(self) -> Quat {
        let n = (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if n < 1e-12 {
            return Quat::IDENTITY;
        }
        Quat {
            w: self.w / n,
            x: self.x / n,
            y: self.y / n,
            z: self.z / n,
        }
    }
    pub fn rotate(self, v: Vec3) -> Vec3 {
        // v' = v + 2w(q x v) + 2 q x (q x v)
        let q = Vec3::new(self.x, self.y, self.z);
        let t = q.cross(v) * 2.0;
        v + t * self.w + q.cross(t)
    }
    /// Yaw (rotation about +Y) in radians of the rotated +Z axis.
    pub fn yaw(self) -> f64 {
        let f = self.rotate(Vec3::new(0.0, 0.0, 1.0));
        f.x.atan2(f.z)
    }
}

/// Wrap an angle in radians to (-PI, PI].
pub fn wrap_angle(a: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    let mut r = a % tau;
    if r <= -std::f64::consts::PI {
        r += tau;
    } else if r > std::f64::consts::PI {
        r -= tau;
    }
    r
}

// ---------------------------------------------------------------- RNG

/// SplitMix64-seeded xorshift64* generator: small, fast, deterministic.
#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng {
            state: if z == 0 { 0xDEAD_BEEF } else { z },
        }
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

// ---------------------------------------------------------------- reports

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

/// Collection of lint findings shared by all validators.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn error(&mut self, code: &str, message: impl Into<String>) {
        self.findings.push(Finding {
            severity: Severity::Error,
            code: code.to_string(),
            message: message.into(),
        });
    }
    pub fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.findings.push(Finding {
            severity: Severity::Warning,
            code: code.to_string(),
            message: message.into(),
        });
    }
    pub fn errors(&self) -> usize {
        self.count(Severity::Error)
    }
    pub fn warnings(&self) -> usize {
        self.count(Severity::Warning)
    }
    fn count(&self, s: Severity) -> usize {
        self.findings.iter().filter(|f| f.severity == s).count()
    }
    pub fn has_code(&self, code: &str) -> bool {
        self.findings.iter().any(|f| f.code == code)
    }
    /// Exit code: 1 if errors (or warnings when `strict`), else 0.
    pub fn exit_code(&self, strict: bool) -> u8 {
        if self.errors() > 0 || (strict && self.warnings() > 0) {
            1
        } else {
            0
        }
    }
    pub fn render(&self) -> String {
        let mut out = String::new();
        for f in &self.findings {
            let tag = match f.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            out.push_str(&format!("  {tag}[{}]: {}\n", f.code, f.message));
        }
        out.push_str(&format!(
            "  {} error(s), {} warning(s)\n",
            self.errors(),
            self.warnings()
        ));
        out
    }
}

/// Parse "x,y" or "x,y,z" into numbers.
pub fn parse_floats(s: &str) -> Result<Vec<f64>> {
    s.split(',')
        .map(|p| {
            p.trim()
                .parse::<f64>()
                .map_err(|e| parse_err(format!("number list '{s}'"), e))
        })
        .collect()
}

/// Append `v` formatted exactly as `format!("{v:.decimals$}")` would, but
/// without the general float formatter (whose exact mode often falls back
/// to slow bignum arithmetic). The exact binary value is scaled by
/// 10^decimals in integer arithmetic and rounded half to even, like `fmt`;
/// non-finite or very large values use `fmt` itself.
pub fn push_fixed(out: &mut String, v: f64, decimals: u32) {
    use std::fmt::Write as _;
    if !v.is_finite() || v.abs() >= 1e15 || decimals > 9 {
        let _ = write!(out, "{:.*}", decimals as usize, v);
        return;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (m, e) = if exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp - 1075)
    };
    let scale = 10u128.pow(decimals);
    // |v| < 1e15 and scale <= 1e9 keep every product below 2^84.
    let n: u128 = if e >= 0 {
        (m as u128 * scale) << e
    } else {
        let sh = (-e) as u32;
        if sh >= 120 {
            0 // below 2^-36 after scaling: rounds to zero
        } else {
            let p = m as u128 * scale;
            let q = p >> sh;
            let r = p & ((1u128 << sh) - 1);
            let half = 1u128 << (sh - 1);
            if r > half || (r == half && q & 1 == 1) {
                q + 1
            } else {
                q
            }
        }
    };
    if bits >> 63 == 1 {
        out.push('-');
    }
    let _ = write!(out, "{}", n / scale);
    if decimals > 0 {
        let _ = write!(out, ".{:0width$}", n % scale, width = decimals as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_fixed_matches_fmt() {
        let mut rng = Rng::new(99);
        let mut vals: Vec<f64> = vec![
            0.0,
            -0.0,
            0.25,
            0.125,
            0.375,
            0.03125,
            -0.03125,
            5e-5,
            1.5e-4,
            2.5,
            1e-300,
            -1e-300,
            5e-324,
            999999.99995,
            0.5,
            1.5,
            -2.5,
            1e14,
            9.99999e14,
            123456.0000005,
        ];
        for _ in 0..20000 {
            let r = rng.next_u64();
            vals.push(f64::from_bits(r));
            vals.push((r % 2_000_000) as f64 / 64.0 - 15625.0);
            vals.push(((r >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 2e3);
            vals.push((r % 100_000) as f64 * 1e-5);
            vals.push(((r % 1_000_000) as f32 * 1e-6) as f64);
        }
        let mut s = String::new();
        for &v in &vals {
            for d in [0u32, 1, 4, 6, 9] {
                s.clear();
                push_fixed(&mut s, v, d);
                assert_eq!(s, format!("{:.*}", d as usize, v), "{v:e} .{d}");
            }
        }
    }

    #[test]
    fn quat_rotates_and_from_to() {
        let q = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), std::f64::consts::FRAC_PI_2);
        let v = q.rotate(Vec3::new(0.0, 0.0, 1.0));
        assert!((v.x - 1.0).abs() < 1e-9 && v.z.abs() < 1e-9);
        assert!((q.yaw() - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        let a = Vec3::new(1.0, 2.0, 0.5);
        let b = Vec3::new(-0.3, 0.1, 2.0);
        let r = Quat::from_to(a, b).rotate(a.normalized());
        assert!(r.distance(b.normalized()) < 1e-9);
    }

    #[test]
    fn rng_is_deterministic_and_in_range() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..1000 {
            let x = a.next_f64();
            assert_eq!(x, b.next_f64());
            assert!((0.0..1.0).contains(&x));
        }
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
    }

    #[test]
    fn wrap_angle_range() {
        assert!((wrap_angle(3.0 * std::f64::consts::PI) - std::f64::consts::PI).abs() < 1e-9);
        assert!((wrap_angle(-0.5) + 0.5).abs() < 1e-12);
    }
}
