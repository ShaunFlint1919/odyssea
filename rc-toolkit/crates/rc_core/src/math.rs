//! 2D fixed-point vectors and exact integer geometry predicates.
//!
//! Race logic (bounds, checkpoints, pickups) is evaluated on the ground plane,
//! so a 2D vector is all the deterministic core needs. Wide products are
//! computed in `i64`/`i128` so they never overflow for tracks within ±16 km.

use crate::fixed::{isqrt_u64, sat_i32, Ang, Fx};
use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Serialize, Deserialize)]
pub struct V2 {
    pub x: Fx,
    pub y: Fx,
}

impl V2 {
    pub const ZERO: V2 = V2 {
        x: Fx::ZERO,
        y: Fx::ZERO,
    };

    #[inline]
    pub const fn new(x: Fx, y: Fx) -> V2 {
        V2 { x, y }
    }
    pub fn from_f64(x: f64, y: f64) -> V2 {
        V2::new(Fx::from_f64(x), Fx::from_f64(y))
    }
    pub fn to_f64(self) -> [f64; 2] {
        [self.x.to_f64(), self.y.to_f64()]
    }
    /// Unit vector for a heading.
    #[inline]
    pub fn from_angle(a: Ang) -> V2 {
        V2::new(a.cos(), a.sin())
    }
    #[inline]
    pub fn scale(self, k: Fx) -> V2 {
        V2::new(self.x * k, self.y * k)
    }
    /// Left-hand normal (rotated +90°).
    #[inline]
    pub fn perp(self) -> V2 {
        V2::new(-self.y, self.x)
    }
    /// Dot product in Q32 (raw `i64`), never overflows.
    #[inline]
    pub fn dot_raw(self, o: V2) -> i64 {
        self.x.0 as i64 * o.x.0 as i64 + self.y.0 as i64 * o.y.0 as i64
    }
    /// 2D cross product (z of 3D cross) in Q32.
    #[inline]
    pub fn cross_raw(self, o: V2) -> i64 {
        self.x.0 as i64 * o.y.0 as i64 - self.y.0 as i64 * o.x.0 as i64
    }
    #[inline]
    pub fn dot(self, o: V2) -> Fx {
        Fx(sat_i32(self.dot_raw(o) >> 16))
    }
    #[inline]
    pub fn cross(self, o: V2) -> Fx {
        Fx(sat_i32(self.cross_raw(o) >> 16))
    }
    #[inline]
    pub fn len2_raw(self) -> i64 {
        self.dot_raw(self)
    }
    pub fn len(self) -> Fx {
        Fx(sat_i32(isqrt_u64(self.len2_raw() as u64) as i64))
    }
    pub fn normalize(self) -> V2 {
        let l = self.len();
        if l.0 == 0 {
            return V2::ZERO;
        }
        V2::new(self.x / l, self.y / l)
    }
    #[inline]
    pub fn dist2_raw(self, o: V2) -> i64 {
        (self - o).len2_raw()
    }
}

impl Add for V2 {
    type Output = V2;
    #[inline]
    fn add(self, o: V2) -> V2 {
        V2::new(self.x + o.x, self.y + o.y)
    }
}
impl Sub for V2 {
    type Output = V2;
    #[inline]
    fn sub(self, o: V2) -> V2 {
        V2::new(self.x - o.x, self.y - o.y)
    }
}
impl Neg for V2 {
    type Output = V2;
    #[inline]
    fn neg(self) -> V2 {
        V2::new(-self.x, -self.y)
    }
}
impl AddAssign for V2 {
    #[inline]
    fn add_assign(&mut self, o: V2) {
        *self = *self + o;
    }
}
impl SubAssign for V2 {
    #[inline]
    fn sub_assign(&mut self, o: V2) {
        *self = *self - o;
    }
}

#[inline]
fn orient(a: V2, b: V2, c: V2) -> i32 {
    (b - a).cross_raw(c - a).signum() as i32
}

/// True when the motion `p0 -> p1` crosses the gate `a -> b`.
///
/// Half-open: `p0` must be strictly on one side, `p1` may land exactly on the
/// line. That way a car that stops on a gate is counted once, not twice.
pub fn crosses_gate(p0: V2, p1: V2, a: V2, b: V2) -> bool {
    let d0 = orient(a, b, p0);
    let d1 = orient(a, b, p1);
    if d0 == 0 || d0 == d1 {
        return false;
    }
    let e0 = orient(p0, p1, a);
    let e1 = orient(p0, p1, b);
    e0 * e1 <= 0
}

/// Proper or touching intersection of two closed segments.
pub fn segments_intersect(p1: V2, p2: V2, q1: V2, q2: V2) -> bool {
    let d1 = orient(q1, q2, p1);
    let d2 = orient(q1, q2, p2);
    let d3 = orient(p1, p2, q1);
    let d4 = orient(p1, p2, q2);
    if d1 * d2 < 0 && d3 * d4 < 0 {
        return true;
    }
    let on = |a: V2, b: V2, c: V2| {
        c.x >= a.x.min(b.x) && c.x <= a.x.max(b.x) && c.y >= a.y.min(b.y) && c.y <= a.y.max(b.y)
    };
    (d1 == 0 && on(q1, q2, p1))
        || (d2 == 0 && on(q1, q2, p2))
        || (d3 == 0 && on(p1, p2, q1))
        || (d4 == 0 && on(p1, p2, q2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_crossing_is_half_open() {
        let a = V2::from_f64(0.0, -5.0);
        let b = V2::from_f64(0.0, 5.0);
        assert!(crosses_gate(
            V2::from_f64(-1.0, 0.0),
            V2::from_f64(1.0, 0.0),
            a,
            b
        ));
        assert!(crosses_gate(
            V2::from_f64(-1.0, 0.0),
            V2::from_f64(0.0, 0.0),
            a,
            b
        ));
        assert!(!crosses_gate(
            V2::from_f64(0.0, 0.0),
            V2::from_f64(1.0, 0.0),
            a,
            b
        ));
        assert!(!crosses_gate(
            V2::from_f64(-1.0, 9.0),
            V2::from_f64(1.0, 9.0),
            a,
            b
        ));
    }

    #[test]
    fn normalize_is_unit() {
        let v = V2::from_f64(3.0, 4.0).normalize();
        assert!((v.len().to_f64() - 1.0).abs() < 1e-3);
    }
}
