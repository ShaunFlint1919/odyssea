//! Submerged volume and center of buoyancy of a closed triangle mesh at a
//! horizontal waterline, by clipping triangles and summing signed tetrahedra
//! against a reference point on the water plane (the cap contributes zero).
//! Bisection on the waterline predicts the float height for a given mass.

use crate::common::{Mesh, Vec3};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Submerged {
    pub level: f64,
    pub volume: f64,
    pub center: [f64; 3],
}

#[inline(always)]
/// Clips triangle to the half-space `p[axis] <= level`; returns vertex count (0..=4).
fn clip(tri: [Vec3; 3], axis: usize, level: f64, out: &mut [Vec3; 4]) -> usize {
    let mut n = 0;
    for i in 0..3 {
        let a = tri[i];
        let b = tri[(i + 1) % 3];
        let da = level - a.get(axis);
        let db = level - b.get(axis);
        if da >= 0.0 {
            out[n] = a;
            n += 1;
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            out[n] = a + (b - a) * t;
            n += 1;
        }
    }
    n
}

/// A mesh prepared for repeated waterline queries along one axis: the bounds
/// are computed once and the clipping code is specialized per axis. Results
/// are bit-identical to [`submerged`].
#[derive(Debug, Clone)]
pub struct Prepared {
    axis: usize,
    verts: Vec<Vec3>,
    tris: Vec<[usize; 3]>,
    lo: Vec3,
    hi: Vec3,
}

impl Prepared {
    pub fn new(mesh: &Mesh, axis: usize) -> Self {
        let (lo, hi) = mesh.bounds();
        Self {
            axis,
            verts: mesh.verts.clone(),
            tris: mesh.tris.clone(),
            lo,
            hi,
        }
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        (self.lo, self.hi)
    }

    /// Submerged volume and centroid below `level`.
    pub fn submerged(&self, level: f64) -> Submerged {
        // monomorphized per axis so the coordinate selects compile away
        match self.axis {
            0 => self.submerged_on::<0>(level),
            1 => self.submerged_on::<1>(level),
            _ => self.submerged_on::<2>(level),
        }
    }

    fn submerged_on<const AXIS: usize>(&self, level: f64) -> Submerged {
        let mut p0 = (self.lo + self.hi) * 0.5;
        p0.set(AXIS, level);
        let mut vol = 0.0;
        let mut moment = Vec3::ZERO;
        let mut poly = [Vec3::ZERO; 4];
        let v = &self.verts;
        for t in &self.tris {
            let tri = [v[t[0]], v[t[1]], v[t[2]]];
            let n = clip(tri, AXIS, level, &mut poly);
            for k in 1..n.saturating_sub(1) {
                let (a, b, c) = (poly[0] - p0, poly[k] - p0, poly[k + 1] - p0);
                let v = a.dot(b.cross(c)) / 6.0;
                vol += v;
                moment += (p0 * 4.0 + a + b + c) * (v / 4.0);
            }
        }
        let center = if vol.abs() > 1e-15 { moment / vol } else { p0 };
        Submerged {
            level,
            volume: vol,
            center: center.to_array(),
        }
    }

    /// Waterline at which displaced water mass equals `mass`, or None if it sinks.
    pub fn float_level(&self, mass: f64, density: f64) -> Option<Submerged> {
        let (mut a, mut b) = (self.lo.get(self.axis), self.hi.get(self.axis));
        let full = self.submerged(b);
        if full.volume * density < mass {
            return None;
        }
        for _ in 0..60 {
            let m = 0.5 * (a + b);
            if self.submerged(m).volume * density < mass {
                a = m;
            } else {
                b = m;
            }
        }
        Some(self.submerged(0.5 * (a + b)))
    }
}

/// Submerged volume and centroid below `level` along `axis` (0 = x, 1 = y, 2 = z).
pub fn submerged(mesh: &Mesh, axis: usize, level: f64) -> Submerged {
    Prepared::new(mesh, axis).submerged(level)
}

/// Waterline at which displaced water mass equals `mass`, or None if it sinks.
pub fn float_level(mesh: &Mesh, axis: usize, mass: f64, density: f64) -> Option<Submerged> {
    Prepared::new(mesh, axis).float_level(mass, density)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::parse_obj;

    /// Box 2 x 1 x 4 (x, y, z), y-up, from y = -0.5 to 0.5.
    fn boat() -> Mesh {
        let obj = "v -1 -0.5 -2\nv 1 -0.5 -2\nv 1 0.5 -2\nv -1 0.5 -2\n\
                   v -1 -0.5 2\nv 1 -0.5 2\nv 1 0.5 2\nv -1 0.5 2\n\
                   f 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 4 8 7 3\nf 1 5 8 4\nf 2 3 7 6\n";
        parse_obj(obj, "boat").unwrap()
    }

    #[test]
    fn box_volume_and_center() {
        let m = boat();
        assert!((m.signed_volume() - 8.0).abs() < 1e-12);
        assert_eq!(m.open_edges(), 0);
        let s = submerged(&m, 1, 0.0);
        assert!((s.volume - 4.0).abs() < 1e-12);
        assert!((s.center[1] + 0.25).abs() < 1e-12);
        assert!(s.center[0].abs() < 1e-12 && s.center[2].abs() < 1e-12);
    }

    #[test]
    fn float_height_matches_archimedes() {
        let m = boat();
        // 2000 kg in fresh water: draft = 2000 / (1000 * 8 m^2) = 0.25 m
        let f = float_level(&m, 1, 2000.0, 1000.0).unwrap();
        assert!((f.level - (-0.25)).abs() < 1e-9, "{f:?}");
        assert!(float_level(&m, 1, 9000.0, 1000.0).is_none());
    }
}
