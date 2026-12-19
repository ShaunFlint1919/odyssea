//! Minimal 3D vector math and spline helpers.

use std::ops::{Add, Mul, Neg, Sub};

/// A 3-component f32 vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3::new(0.0, 0.0, 0.0);
    pub const UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    #[inline]
    pub fn from_arr(a: [f32; 3]) -> Self {
        Self::new(a[0], a[1], a[2])
    }
    #[inline]
    pub fn to_arr(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }
    #[inline]
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    #[inline]
    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }
    /// Unit vector, or zero for degenerate input.
    #[inline]
    pub fn normalize(self) -> Self {
        let l = self.length();
        if l > 1e-12 {
            self * (1.0 / l)
        } else {
            Self::ZERO
        }
    }
    #[inline]
    pub fn lerp(self, o: Self, t: f32) -> Self {
        self + (o - self) * t
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    #[inline]
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    #[inline]
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    #[inline]
    fn mul(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for Vec3 {
    type Output = Vec3;
    #[inline]
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

/// Centripetal Catmull-Rom (alpha = 0.5) between `p1` and `p2`, `t` in [0,1].
///
/// Uses the Barry-Goldman pyramid; centripetal parameterisation avoids cusps
/// and self-intersections that uniform Catmull-Rom produces on uneven spacing.
pub fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    #[inline]
    fn knot(ti: f32, a: Vec3, b: Vec3) -> f32 {
        ti + (b - a).length().sqrt().max(1e-4)
    }
    let t0 = 0.0;
    let t1 = knot(t0, p0, p1);
    let t2 = knot(t1, p1, p2);
    let t3 = knot(t2, p2, p3);
    let u = t1 + (t2 - t1) * t;
    let a1 = p0 * ((t1 - u) / (t1 - t0)) + p1 * ((u - t0) / (t1 - t0));
    let a2 = p1 * ((t2 - u) / (t2 - t1)) + p2 * ((u - t1) / (t2 - t1));
    let a3 = p2 * ((t3 - u) / (t3 - t2)) + p3 * ((u - t2) / (t3 - t2));
    let b1 = a1 * ((t2 - u) / (t2 - t0)) + a2 * ((u - t0) / (t2 - t0));
    let b2 = a2 * ((t3 - u) / (t3 - t1)) + a3 * ((u - t1) / (t3 - t1));
    b1 * ((t2 - u) / (t2 - t1)) + b2 * ((u - t1) / (t2 - t1))
}

/// Evaluate a centripetal Catmull-Rom spline through `pts` at global
/// parameter `s` in `[0, pts.len()-1]`. End points are mirrored.
pub fn spline_eval(pts: &[Vec3], s: f32) -> Vec3 {
    let n = pts.len();
    match n {
        0 => return Vec3::ZERO,
        1 => return pts[0],
        _ => {}
    }
    let s = s.clamp(0.0, (n - 1) as f32);
    let i = (s.floor() as usize).min(n - 2);
    let t = s - i as f32;
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p0 = if i == 0 { p1 * 2.0 - p2 } else { pts[i - 1] };
    let p3 = if i + 2 < n { pts[i + 2] } else { p2 * 2.0 - p1 };
    catmull_rom(p0, p1, p2, p3, t)
}

/// Smoothstep-style ease in/out on [0,1].
#[inline]
pub fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catmull_rom_interpolates_endpoints() {
        let p = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 0.0),
            Vec3::new(4.0, 1.0, 0.0),
        ];
        let a = catmull_rom(p[0], p[1], p[2], p[3], 0.0);
        let b = catmull_rom(p[0], p[1], p[2], p[3], 1.0);
        assert!((a - p[1]).length() < 1e-4);
        assert!((b - p[2]).length() < 1e-4);
    }

    #[test]
    fn spline_straight_line_stays_on_line() {
        let pts: Vec<Vec3> = (0..5).map(|i| Vec3::new(i as f32, 0.0, 0.0)).collect();
        for k in 0..=40 {
            let s = k as f32 * 0.1;
            let p = spline_eval(&pts, s);
            assert!(p.y.abs() < 1e-4 && (p.x - s).abs() < 1e-3, "{p:?} at {s}");
        }
    }
}
