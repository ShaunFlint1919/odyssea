//! XR play-area / guardian fit checking: polygon containment with rotation and
//! translation search, reach-height checks and suggested level scaling.

use crate::error::{invalid, Result};
use serde::{Deserialize, Serialize};

/// 2D point on the floor plane (x, z metres).
pub type P2 = [f64; 2];

fn default_margin() -> f64 {
    0.3
}
fn yes() -> bool {
    true
}

/// Level walkable footprint plus interactables. Origin = player start.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Level {
    pub name: String,
    pub bounds: Vec<P2>,
    #[serde(default = "default_margin")]
    pub wall_margin: f64,
    #[serde(default, rename = "interactable")]
    pub interactables: Vec<Interactable>,
}

/// Something the player must reach.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Interactable {
    pub name: String,
    pub pos: P2,
    pub height: f64,
}

/// A target play-area profile.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlayArea {
    pub name: String,
    #[serde(default)]
    pub polygon: Vec<P2>,
    #[serde(default)]
    pub size: Option<P2>,
    #[serde(default)]
    pub seated: bool,
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default)]
    pub min_reach: Option<f64>,
    #[serde(default)]
    pub max_reach: Option<f64>,
    /// Seated: max horizontal distance from the seat to interactables.
    #[serde(default)]
    pub arm_reach: Option<f64>,
}

impl PlayArea {
    pub fn poly(&self) -> Vec<P2> {
        if !self.polygon.is_empty() {
            return self.polygon.clone();
        }
        let [w, d] = self.size.unwrap_or([1.0, 1.0]);
        vec![
            [-w / 2.0, -d / 2.0],
            [w / 2.0, -d / 2.0],
            [w / 2.0, d / 2.0],
            [-w / 2.0, d / 2.0],
        ]
    }
    pub fn reach_range(&self) -> (f64, f64) {
        let (lo, hi) = if self.seated { (0.5, 1.4) } else { (0.4, 1.9) };
        (self.min_reach.unwrap_or(lo), self.max_reach.unwrap_or(hi))
    }
}

/// Input file.
#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    pub level: Level,
    #[serde(rename = "play_area")]
    pub areas: Vec<PlayArea>,
}

/// Shoelace area (absolute).
pub fn area(poly: &[P2]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

/// Vertex centroid.
pub fn centroid(poly: &[P2]) -> P2 {
    let n = poly.len().max(1) as f64;
    let s = poly
        .iter()
        .fold([0.0, 0.0], |a, p| [a[0] + p[0], a[1] + p[1]]);
    [s[0] / n, s[1] / n]
}

/// Even-odd point-in-polygon.
pub fn point_in_polygon(p: P2, poly: &[P2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn cross(o: P2, a: P2, b: P2) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Proper segment intersection (shared endpoints/touching do not count).
pub fn segments_cross(a: P2, b: P2, c: P2, d: P2) -> bool {
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    ((d1 > 1e-12 && d2 < -1e-12) || (d1 < -1e-12 && d2 > 1e-12))
        && ((d3 > 1e-12 && d4 < -1e-12) || (d3 < -1e-12 && d4 > 1e-12))
}

/// Distance from point to segment.
pub fn dist_point_segment(p: P2, a: P2, b: P2) -> f64 {
    let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / len2).clamp(0.0, 1.0)
    };
    (p[0] - a[0] - t * vx).hypot(p[1] - a[1] - t * vy)
}

/// Distance from a point to the polygon boundary.
pub fn dist_to_boundary(p: P2, poly: &[P2]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| dist_point_segment(p, poly[i], poly[(i + 1) % n]))
        .fold(f64::INFINITY, f64::min)
}

/// Is `inner` fully inside `outer` (supports non-convex `outer`)?
pub fn contains(outer: &[P2], inner: &[P2]) -> bool {
    if !inner.iter().all(|&p| point_in_polygon(p, outer)) {
        return false;
    }
    let (n, m) = (outer.len(), inner.len());
    for i in 0..m {
        let (a, b) = (inner[i], inner[(i + 1) % m]);
        for j in 0..n {
            if segments_cross(a, b, outer[j], outer[(j + 1) % n]) {
                return false;
            }
        }
    }
    true
}

/// Placement of the level inside an area.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct Fit {
    pub scale: f64,
    pub rotation_deg: f64,
    pub offset: P2,
}

impl Fit {
    pub fn apply(&self, p: P2, pivot: P2) -> P2 {
        let (s, c) = self.rotation_deg.to_radians().sin_cos();
        let (x, y) = (
            (p[0] - pivot[0]) * self.scale,
            (p[1] - pivot[1]) * self.scale,
        );
        [
            x * c - y * s + self.offset[0],
            x * s + y * c + self.offset[1],
        ]
    }
}

/// Search rotations and translations for the largest uniform scale (<= 1)
/// at which the level footprint fits inside the area.
pub fn best_fit(level: &[P2], area_poly: &[P2], rot_step_deg: f64) -> Result<Fit> {
    if level.len() < 3 || area_poly.len() < 3 {
        return invalid("polygons need at least 3 vertices");
    }
    if rot_step_deg <= 0.0 {
        return invalid("rotation step must be > 0");
    }
    let pivot = centroid(level);
    let ac = centroid(area_poly);
    // Candidate offsets: the area centroid first, then a 9x9 grid over the
    // area's bounding box (points inside the area only).
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in area_poly {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let mut offsets = vec![ac];
    for i in 0..=8 {
        for j in 0..=8 {
            let o = [
                lo[0] + (hi[0] - lo[0]) * i as f64 / 8.0,
                lo[1] + (hi[1] - lo[1]) * j as f64 / 8.0,
            ];
            if point_in_polygon(o, area_poly) {
                offsets.push(o);
            }
        }
    }
    let mut scratch = vec![[0.0, 0.0]; level.len()];
    let mut best = Fit {
        scale: 0.0,
        rotation_deg: 0.0,
        offset: ac,
    };
    let steps = (360.0 / rot_step_deg).round().max(1.0) as usize;
    let fits = |f: &Fit, scratch: &mut Vec<P2>| {
        for (d, &p) in scratch.iter_mut().zip(level) {
            *d = f.apply(p, pivot);
        }
        contains(area_poly, scratch)
    };
    for r in 0..steps {
        let rot = r as f64 * rot_step_deg;
        for &off in &offsets {
            let mut f = Fit {
                scale: 1.0,
                rotation_deg: rot,
                offset: off,
            };
            if fits(&f, &mut scratch) {
                return Ok(f);
            }
            let (mut lo, mut hi) = (best.scale, 1.0);
            f.scale = lo.max(1e-6);
            if !fits(&f, &mut scratch) && lo > 0.0 {
                continue;
            }
            for _ in 0..20 {
                let mid = 0.5 * (lo + hi);
                f.scale = mid;
                if fits(&f, &mut scratch) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if lo > best.scale {
                best = Fit {
                    scale: lo,
                    rotation_deg: rot,
                    offset: off,
                };
            }
        }
    }
    Ok(best)
}

/// Per-area verdict.
#[derive(Clone, Debug, Serialize)]
pub struct AreaReport {
    pub name: String,
    pub required: bool,
    pub area_m2: f64,
    pub fit: Fit,
    pub fits_at_full_scale: bool,
    pub suggested_scale: f64,
    pub issues: Vec<String>,
    pub pass: bool,
}

/// Check the level against every play area.
pub fn check(cfg: &Config, rot_step_deg: f64) -> Result<Vec<AreaReport>> {
    let lvl = &cfg.level;
    let pivot = centroid(&lvl.bounds);
    let mut out = Vec::new();
    for a in &cfg.areas {
        let poly = a.poly();
        let fit = best_fit(&lvl.bounds, &poly, rot_step_deg)?;
        let full = fit.scale >= 1.0 - 1e-9;
        let mut issues = Vec::new();
        if !full {
            issues.push(format!(
                "level footprint does not fit; scale level by {:.2}",
                fit.scale
            ));
        }
        let (lo, hi) = a.reach_range();
        let seat = fit.apply([0.0, 0.0], pivot);
        for it in &lvl.interactables {
            if it.height < lo || it.height > hi {
                issues.push(format!(
                    "'{}' at height {:.2} m outside reach {lo:.2}-{hi:.2} m",
                    it.name, it.height
                ));
            }
            let p = fit.apply(it.pos, pivot);
            if !point_in_polygon(p, &poly) {
                issues.push(format!("'{}' lies outside the play area", it.name));
            } else if dist_to_boundary(p, &poly) < lvl.wall_margin {
                issues.push(format!(
                    "'{}' is {:.2} m from the boundary (< {:.2} m hand margin)",
                    it.name,
                    dist_to_boundary(p, &poly),
                    lvl.wall_margin
                ));
            }
            if a.seated {
                let d = (p[0] - seat[0]).hypot(p[1] - seat[1]);
                let reach = a.arm_reach.unwrap_or(0.75);
                if d > reach {
                    issues.push(format!(
                        "'{}' is {d:.2} m from the seat (> {reach:.2} m arm reach)",
                        it.name
                    ));
                }
            }
        }
        out.push(AreaReport {
            name: a.name.clone(),
            required: a.required,
            area_m2: area(&poly),
            fit,
            fits_at_full_scale: full,
            suggested_scale: fit.scale,
            pass: issues.is_empty(),
            issues,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(w: f64, d: f64) -> Vec<P2> {
        vec![
            [-w / 2.0, -d / 2.0],
            [w / 2.0, -d / 2.0],
            [w / 2.0, d / 2.0],
            [-w / 2.0, d / 2.0],
        ]
    }

    #[test]
    fn small_square_fits_big_square() {
        let f = best_fit(&rect(1.0, 1.0), &rect(2.0, 2.0), 15.0).unwrap();
        assert_eq!(f.scale, 1.0);
        let f = best_fit(&rect(4.0, 4.0), &rect(2.0, 2.0), 15.0).unwrap();
        assert!((f.scale - 0.5).abs() < 0.01, "{f:?}");
    }

    #[test]
    fn rotation_allows_fit() {
        let f = best_fit(&rect(2.0, 1.0), &rect(1.2, 2.2), 15.0).unwrap();
        assert_eq!(f.scale, 1.0);
        assert!((f.rotation_deg - 90.0).abs() < 1e-9 || (f.rotation_deg - 270.0).abs() < 1e-9);
    }

    #[test]
    fn non_convex_area_rejects_edge_crossing() {
        let l_shape = vec![
            [0.0, 0.0],
            [3.0, 0.0],
            [3.0, 1.0],
            [1.0, 1.0],
            [1.0, 3.0],
            [0.0, 3.0],
        ];
        let inner = vec![[0.5, 0.5], [2.5, 0.5], [2.5, 0.8], [0.5, 2.5]];
        assert!(!contains(&l_shape, &inner));
        assert!(contains(
            &l_shape,
            &[[0.2, 0.2], [2.8, 0.2], [2.8, 0.8], [0.2, 0.8]]
        ));
        assert!((area(&l_shape) - 5.0).abs() < 1e-12);
    }
}
