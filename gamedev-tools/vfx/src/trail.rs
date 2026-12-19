//! Ribbon / trail mesh generation from a polyline: centripetal Catmull-Rom
//! smoothing, min-distance decimation, parallel-transport side frames,
//! width-over-length, UV tiling and fold (self-intersection) detection.

use crate::curve::{Curve, Lut};
use crate::error::{Result, VfxError};
use crate::math::{spline_eval, Vec3};
use serde::Serialize;
use std::fmt::Write as _;

/// UV mapping along the trail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UvMode {
    /// u spans [0,1] over the whole trail.
    Stretch,
    /// u advances 1 per `len` world units.
    Tile(f32),
}

/// Trail build parameters.
#[derive(Clone, Debug)]
pub struct TrailParams {
    pub subdiv: u32,
    pub min_seg: f32,
    pub base_width: f32,
    pub width_over_length: Curve<1>,
    pub uv: UvMode,
    pub up: Vec3,
}

/// One input path sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathPoint {
    pub pos: Vec3,
    pub width: f32,
}

/// Parse `x,y,z[,width]` CSV (optional header, `#` comments).
pub fn parse_csv(text: &str) -> Result<Vec<PathPoint>> {
    let mut out = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        let nums: std::result::Result<Vec<f32>, _> =
            cols.iter().map(|c| c.parse::<f32>()).collect();
        match nums {
            Ok(v) if v.len() >= 3 && v.iter().all(|x| x.is_finite()) => out.push(PathPoint {
                pos: Vec3::new(v[0], v[1], v[2]),
                width: v.get(3).copied().unwrap_or(1.0),
            }),
            _ if out.is_empty() && ln == 0 => continue, // header
            _ => {
                return Err(VfxError::Invalid(format!(
                    "line {}: expected x,y,z[,width]",
                    ln + 1
                )))
            }
        }
    }
    if out.len() < 2 {
        return Err(VfxError::Invalid("path needs at least 2 points".into()));
    }
    Ok(out)
}

/// Generated ribbon mesh (two vertices per kept path point).
#[derive(Clone, Debug, Default)]
pub struct TrailMesh {
    pub positions: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub tris: Vec<[u32; 3]>,
}

/// Build statistics.
#[derive(Clone, Debug, Serialize)]
pub struct TrailStats {
    pub input_points: usize,
    pub smoothed_points: usize,
    pub kept_points: usize,
    pub length: f32,
    pub vertices: usize,
    pub triangles: usize,
    /// Points where half-width exceeds the local radius of curvature.
    pub folds: usize,
    pub min_radius: f32,
    pub max_width: f32,
}

/// Circumradius of triangle (a, b, c); infinite for collinear points.
fn circumradius(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    let (ab, bc, ca) = ((b - a).length(), (c - b).length(), (a - c).length());
    let area2 = (b - a).cross(c - a).length();
    if area2 < 1e-9 {
        f32::INFINITY
    } else {
        ab * bc * ca / (2.0 * area2)
    }
}

/// Build the ribbon.
pub fn build(path: &[PathPoint], p: &TrailParams) -> Result<(TrailMesh, TrailStats)> {
    if path.len() < 2 {
        return Err(VfxError::Invalid("path needs at least 2 points".into()));
    }
    let sub = p.subdiv.max(1);
    let pos: Vec<Vec3> = path.iter().map(|q| q.pos).collect();
    let n_smooth = (path.len() - 1) * sub as usize + 1;
    // 1+2. Smooth and decimate in one pass.
    let mut kept: Vec<PathPoint> = Vec::with_capacity(n_smooth);
    for k in 0..n_smooth {
        let s = k as f32 / sub as f32;
        let i = (s.floor() as usize).min(path.len() - 2);
        let f = s - i as f32;
        let q = PathPoint {
            pos: spline_eval(&pos, s),
            width: path[i].width + (path[i + 1].width - path[i].width) * f,
        };
        let last = k == n_smooth - 1;
        match kept.last() {
            None => kept.push(q),
            Some(prev) if (q.pos - prev.pos).length() >= p.min_seg => kept.push(q),
            Some(_) if last => {
                if kept.len() > 1 {
                    kept.pop();
                }
                kept.push(q);
            }
            _ => {}
        }
    }
    let m = kept.len();
    if m < 2 {
        return Err(VfxError::Invalid(
            "path collapses to a point after decimation".into(),
        ));
    }
    // 3. Arc length.
    let mut arc = Vec::with_capacity(m);
    arc.push(0.0f32);
    for i in 1..m {
        arc.push(arc[i - 1] + (kept[i].pos - kept[i - 1].pos).length());
    }
    let total = arc[m - 1].max(1e-6);
    let lut: Lut<1> = p.width_over_length.bake(256);
    // 4. Parallel-transport frames and vertices.
    let mut mesh = TrailMesh {
        positions: Vec::with_capacity(2 * m),
        uvs: Vec::with_capacity(2 * m),
        tris: Vec::with_capacity(2 * (m - 1)),
    };
    let tangent = |i: usize| -> Vec3 {
        let (a, b) = (kept[i.saturating_sub(1)].pos, kept[(i + 1).min(m - 1)].pos);
        (b - a).normalize()
    };
    let mut side = tangent(0).cross(p.up).normalize();
    if side.length() < 0.5 {
        side = tangent(0).cross(Vec3::new(1.0, 0.0, 0.0)).normalize();
    }
    let (mut folds, mut min_radius, mut max_width) = (0, f32::INFINITY, 0.0f32);
    for i in 0..m {
        let t = tangent(i);
        let proj = side - t * side.dot(t);
        if proj.length() > 1e-6 {
            side = proj.normalize();
        }
        let w = p.base_width * lut.sample(arc[i] / total)[0] * kept[i].width;
        max_width = max_width.max(w);
        if i > 0 && i + 1 < m {
            let r = circumradius(kept[i - 1].pos, kept[i].pos, kept[i + 1].pos);
            min_radius = min_radius.min(r);
            if 0.5 * w > r {
                folds += 1;
            }
        }
        let c = kept[i].pos;
        mesh.positions.push(c + side * (0.5 * w));
        mesh.positions.push(c - side * (0.5 * w));
        let u = match p.uv {
            UvMode::Stretch => arc[i] / total,
            UvMode::Tile(len) => arc[i] / len.max(1e-6),
        };
        mesh.uvs.push([u, 0.0]);
        mesh.uvs.push([u, 1.0]);
        if i + 1 < m {
            let b = 2 * i as u32;
            mesh.tris.push([b, b + 1, b + 2]);
            mesh.tris.push([b + 1, b + 3, b + 2]);
        }
    }
    let stats = TrailStats {
        input_points: path.len(),
        smoothed_points: n_smooth,
        kept_points: m,
        length: arc[m - 1],
        vertices: mesh.positions.len(),
        triangles: mesh.tris.len(),
        folds,
        min_radius,
        max_width,
    };
    Ok((mesh, stats))
}

/// Serialise as Wavefront OBJ.
pub fn to_obj(mesh: &TrailMesh, name: &str) -> String {
    let mut s = String::with_capacity(mesh.positions.len() * 64 + mesh.tris.len() * 32);
    let _ = writeln!(s, "# generated by vfx-trails\no {name}");
    for v in &mesh.positions {
        let _ = writeln!(s, "v {:.5} {:.5} {:.5}", v.x, v.y, v.z);
    }
    for t in &mesh.uvs {
        let _ = writeln!(s, "vt {:.5} {:.5}", t[0], t[1]);
    }
    for f in &mesh.tris {
        let (a, b, c) = (f[0] + 1, f[1] + 1, f[2] + 1);
        let _ = writeln!(s, "f {a}/{a} {b}/{b} {c}/{c}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(width: f32, min_seg: f32) -> TrailParams {
        TrailParams {
            subdiv: 4,
            min_seg,
            base_width: width,
            width_over_length: Curve::constant([1.0]),
            uv: UvMode::Tile(1.0),
            up: Vec3::new(0.0, 0.0, 1.0),
        }
    }

    #[test]
    fn straight_line_mesh() {
        let path = parse_csv("x,y,z\n0,0,0\n1,0,0\n2,0,0\n4,0,0\n").unwrap();
        let (mesh, st) = build(&path, &params(0.5, 0.0)).unwrap();
        assert!((st.length - 4.0).abs() < 1e-3);
        assert_eq!(st.vertices, 2 * st.kept_points);
        assert_eq!(st.triangles, 2 * (st.kept_points - 1));
        assert_eq!(st.folds, 0);
        assert!((mesh.positions[0].y.abs() - 0.25).abs() < 1e-5);
        assert!((mesh.uvs.last().unwrap()[0] - 4.0).abs() < 1e-3);
        assert!(
            to_obj(&mesh, "t")
                .lines()
                .filter(|l| l.starts_with("f "))
                .count()
                == st.triangles
        );
    }

    #[test]
    fn decimation_and_fold_detection() {
        let path = parse_csv("0,0,0\n1,0,0\n1,0.2,0\n0,0.2,0\n").unwrap();
        let (_, dense) = build(&path, &params(0.05, 0.0)).unwrap();
        let (_, sparse) = build(&path, &params(0.05, 0.3)).unwrap();
        assert!(sparse.kept_points < dense.kept_points);
        let (_, wide) = build(&path, &params(2.0, 0.0)).unwrap();
        assert!(wide.folds > 0 && dense.folds == 0);
        assert!(parse_csv("1,2\n").is_err());
    }
}
