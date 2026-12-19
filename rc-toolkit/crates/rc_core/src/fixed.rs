//! Q16.16 fixed-point scalar and 16-bit binary angles.
//!
//! Every arithmetic op is saturating and uses only integer instructions, so a
//! given sequence of operations produces bit-identical results on x86, ARM,
//! and WASM, in debug and release.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

const FRAC: u32 = 16;

#[inline]
pub(crate) fn sat_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Integer square root (floor) of a `u64`.
pub fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut c = 0u64;
    let mut d = 1u64 << 62;
    while d > n {
        d >>= 2;
    }
    while d != 0 {
        if x >= c + d {
            x -= c + d;
            c = (c >> 1) + d;
        } else {
            c >>= 1;
        }
        d >>= 2;
    }
    c
}

/// Q16.16 fixed-point number. Range ±32767.99998, resolution 1/65536.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fx(pub i32);

impl Fx {
    pub const FRAC_BITS: u32 = FRAC;
    pub const ZERO: Fx = Fx(0);
    pub const ONE: Fx = Fx(1 << FRAC);
    pub const HALF: Fx = Fx(1 << (FRAC - 1));
    pub const MAX: Fx = Fx(i32::MAX);
    pub const MIN: Fx = Fx(i32::MIN);

    #[inline]
    pub const fn from_raw(raw: i32) -> Fx {
        Fx(raw)
    }
    #[inline]
    pub const fn raw(self) -> i32 {
        self.0
    }
    #[inline]
    pub const fn from_int(v: i32) -> Fx {
        Fx(v << FRAC)
    }
    /// Conversion used only at load/compile time. `round` is IEEE-exact, so
    /// this is deterministic too.
    pub fn from_f32(v: f32) -> Fx {
        Self::from_f64(v as f64)
    }
    pub fn from_f64(v: f64) -> Fx {
        if v.is_nan() {
            return Fx::ZERO;
        }
        Fx(sat_i32((v * 65536.0).round() as i64))
    }
    #[inline]
    pub fn to_f32(self) -> f32 {
        self.0 as f32 / 65536.0
    }
    #[inline]
    pub fn to_f64(self) -> f64 {
        self.0 as f64 / 65536.0
    }
    /// `num / den` as fixed point (truncating toward zero).
    #[inline]
    pub fn from_ratio(num: i32, den: i32) -> Fx {
        if den == 0 {
            return Fx::ZERO;
        }
        Fx(sat_i32(((num as i64) << FRAC) / den as i64))
    }
    #[inline]
    pub fn abs(self) -> Fx {
        Fx(self.0.saturating_abs())
    }
    #[inline]
    pub fn signum(self) -> i32 {
        self.0.signum()
    }
    #[inline]
    pub fn min(self, o: Fx) -> Fx {
        if self.0 <= o.0 {
            self
        } else {
            o
        }
    }
    #[inline]
    pub fn max(self, o: Fx) -> Fx {
        if self.0 >= o.0 {
            self
        } else {
            o
        }
    }
    #[inline]
    pub fn clamp(self, lo: Fx, hi: Fx) -> Fx {
        self.max(lo).min(hi)
    }
    #[inline]
    pub fn mul_int(self, k: i32) -> Fx {
        Fx(sat_i32(self.0 as i64 * k as i64))
    }
    pub fn sqrt(self) -> Fx {
        if self.0 <= 0 {
            return Fx::ZERO;
        }
        Fx(isqrt_u64((self.0 as u64) << FRAC) as i32)
    }
}

impl Add for Fx {
    type Output = Fx;
    #[inline]
    fn add(self, o: Fx) -> Fx {
        Fx(self.0.saturating_add(o.0))
    }
}
impl Sub for Fx {
    type Output = Fx;
    #[inline]
    fn sub(self, o: Fx) -> Fx {
        Fx(self.0.saturating_sub(o.0))
    }
}
impl Neg for Fx {
    type Output = Fx;
    #[inline]
    fn neg(self) -> Fx {
        Fx(self.0.saturating_neg())
    }
}
impl Mul for Fx {
    type Output = Fx;
    #[inline]
    fn mul(self, o: Fx) -> Fx {
        Fx(sat_i32((self.0 as i64 * o.0 as i64) >> FRAC))
    }
}
impl Div for Fx {
    type Output = Fx;
    #[inline]
    fn div(self, o: Fx) -> Fx {
        if o.0 == 0 {
            return if self.0 >= 0 { Fx::MAX } else { Fx::MIN };
        }
        Fx(sat_i32(((self.0 as i64) << FRAC) / o.0 as i64))
    }
}
impl AddAssign for Fx {
    #[inline]
    fn add_assign(&mut self, o: Fx) {
        *self = *self + o;
    }
}
impl SubAssign for Fx {
    #[inline]
    fn sub_assign(&mut self, o: Fx) {
        *self = *self - o;
    }
}
impl fmt::Debug for Fx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.5}", self.to_f64())
    }
}
impl fmt::Display for Fx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.3}", self.to_f64())
    }
}

/// Binary angle: 65536 units per full turn, wraps naturally. 0 = +X axis,
/// counter-clockwise positive (Y up).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ang(pub u16);

impl Ang {
    pub const UNITS_PER_TURN: i64 = 65536;
    pub const QUARTER: u16 = 16384;

    pub fn from_degrees(deg: f64) -> Ang {
        let u = (deg / 360.0 * 65536.0).round() as i64;
        Ang(u.rem_euclid(65536) as u16)
    }
    pub fn from_radians(rad: f64) -> Ang {
        Self::from_degrees(rad.to_degrees())
    }
    pub fn to_degrees(self) -> f64 {
        self.0 as f64 * 360.0 / 65536.0
    }
    #[inline]
    pub fn wrapping_add(self, delta: i32) -> Ang {
        Ang((self.0 as i32).wrapping_add(delta) as u16)
    }
    /// Signed shortest difference `self - other` in angle units.
    #[inline]
    pub fn diff(self, other: Ang) -> i16 {
        self.0.wrapping_sub(other.0) as i16
    }

    /// Deterministic integer sine (max abs error ≈ 2e-4).
    pub fn sin(self) -> Fx {
        let a = self.0 as u32;
        let quadrant = a >> 14;
        let r = a & 0x3FFF;
        let t_units = if quadrant & 1 == 0 { r } else { 0x4000 - r };
        // t in Q16, range [0, 1] maps to [0, pi/2].
        let t = (t_units as i64) << 2;
        let t2 = (t * t) >> 16;
        // Taylor series of sin(pi/2 * t), Q16 coefficients.
        const A: i64 = 102_944; // pi/2
        const B: i64 = 42_334; // (pi/2)^3 / 3!
        const C: i64 = 5_223; // (pi/2)^5 / 5!
        const D: i64 = 307; // (pi/2)^7 / 7!
        let p = C - ((t2 * D) >> 16);
        let p = B - ((t2 * p) >> 16);
        let p = A - ((t2 * p) >> 16);
        // Exact endpoints so axis-aligned headings move exactly straight.
        let s = if t_units == 0x4000 {
            65_536
        } else {
            ((t * p) >> 16).min(65_536) as i32
        };
        if quadrant >= 2 {
            Fx(-s)
        } else {
            Fx(s)
        }
    }
    #[inline]
    pub fn cos(self) -> Fx {
        Ang(self.0.wrapping_add(Self::QUARTER)).sin()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_basics() {
        let a = Fx::from_f64(2.5);
        let b = Fx::from_int(4);
        assert_eq!((a * b).to_f64(), 10.0);
        assert!(((b / a).to_f64() - 1.6).abs() < 1e-4);
        assert_eq!(Fx::from_int(9).sqrt().to_f64(), 3.0);
        assert_eq!(Fx::MAX + Fx::ONE, Fx::MAX, "saturating add");
        assert_eq!(Fx::ONE / Fx::ZERO, Fx::MAX);
    }

    #[test]
    fn sine_accuracy_and_symmetry() {
        let mut worst = 0.0f64;
        for u in (0..65536u32).step_by(7) {
            let a = Ang(u as u16);
            let exact = (u as f64 / 65536.0 * std::f64::consts::TAU).sin();
            worst = worst.max((a.sin().to_f64() - exact).abs());
            assert_eq!(a.sin(), -Ang((u as u16).wrapping_neg()).sin());
        }
        assert!(worst < 5e-4, "sin error {worst}");
        assert_eq!(Ang(0).cos(), Fx::ONE);
        assert_eq!(Ang(Ang::QUARTER).sin(), Fx::ONE);
    }

    #[test]
    fn isqrt_matches_float() {
        for n in [0u64, 1, 2, 3, 4, 15, 16, 17, 1 << 40, u64::MAX] {
            let r = isqrt_u64(n);
            assert!(r.checked_mul(r).is_some_and(|v| v <= n));
            assert!((r + 1).checked_mul(r + 1).is_none_or(|v| v > n));
        }
    }
}
