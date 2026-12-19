//! 3D quickhull with a vertex budget, plus an approximate convex decomposition
//! that voxelizes a closed mesh and recursively splits voxel sets until each
//! part's voxel volume fills its convex hull well enough.

use crate::common::{Mesh, PhysError, Result, Vec3};

#[derive(Debug, Clone)]
struct Face {
    v: [usize; 3],
    n: Vec3,
    d: f64,
    outside: Vec<usize>,
    /// First farthest outside point (index, distance), kept up to date on push.
    best: Option<(usize, f64)>,
    alive: bool,
}

impl Face {
    fn new(pts: &[Vec3], a: usize, b: usize, c: usize) -> Self {
        let n = (pts[b] - pts[a]).cross(pts[c] - pts[a]).normalized();
        Self {
            v: [a, b, c],
            n,
            d: n.dot(pts[a]),
            outside: Vec::new(),
            best: None,
            alive: true,
        }
    }
    fn dist(&self, p: Vec3) -> f64 {
        self.n.dot(p) - self.d
    }
    /// Adds an outside point whose distance to this face is `d`.
    fn push_outside(&mut self, i: usize, d: f64) {
        self.outside.push(i);
        if self.best.is_none_or(|(_, bd)| d > bd) {
            self.best = Some((i, d));
        }
    }
}

/// Assigns point `i` to the first face it is more than `eps` outside of.
fn assign(faces: &mut [Face], i: usize, p: Vec3, eps: f64) {
    for f in faces {
        let d = f.dist(p);
        if d > eps {
            f.push_outside(i, d);
            return;
        }
    }
}

/// Result of a hull computation.
#[derive(Debug, Clone)]
pub struct HullResult {
    pub mesh: Mesh,
    /// Largest distance of any input point outside the hull planes (0 for an exact hull).
    pub max_outside: f64,
}

fn farthest_from_line(pts: &[Vec3], a: Vec3, b: Vec3) -> (usize, f64) {
    let dir = (b - a).normalized();
    let mut best = (0, -1.0);
    for (i, &p) in pts.iter().enumerate() {
        let d = (p - a).cross(dir).len();
        if d > best.1 {
            best = (i, d);
        }
    }
    best
}

/// Computes the convex hull of `pts`, adding at most `max_verts` vertices
/// (greedy farthest-point order, so a truncated hull is a good approximation).
pub fn quickhull(pts: &[Vec3], max_verts: usize) -> Result<HullResult> {
    if pts.len() < 4 {
        return Err(PhysError::Invalid("hull needs at least 4 points".into()));
    }
    let max_verts = max_verts.max(4);
    let (mut lo, mut hi) = (Vec3::splat(f64::INFINITY), Vec3::splat(f64::NEG_INFINITY));
    for &p in pts {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let scale = (hi - lo).len().max(1e-12);
    let eps = scale * 1e-9;

    // initial simplex: widest pair among axis extremes
    let mut ext = [0usize; 6];
    for (i, p) in pts.iter().enumerate() {
        for axis in 0..3 {
            if p.get(axis) < pts[ext[axis * 2]].get(axis) {
                ext[axis * 2] = i;
            }
            if p.get(axis) > pts[ext[axis * 2 + 1]].get(axis) {
                ext[axis * 2 + 1] = i;
            }
        }
    }
    let (mut i0, mut i1, mut best) = (0, 0, -1.0);
    for a in 0..6 {
        for b in a + 1..6 {
            let d = (pts[ext[a]] - pts[ext[b]]).len();
            if d > best {
                (i0, i1, best) = (ext[a], ext[b], d);
            }
        }
    }
    let (i2, dl) = farthest_from_line(pts, pts[i0], pts[i1]);
    if best < eps || dl < eps {
        return Err(PhysError::Invalid(
            "degenerate point set (collinear)".into(),
        ));
    }
    let plane = Face::new(pts, i0, i1, i2);
    let (mut i3, mut dp) = (0, 0.0f64);
    for (i, &p) in pts.iter().enumerate() {
        let d = plane.dist(p);
        if d.abs() > dp.abs() {
            (i3, dp) = (i, d);
        }
    }
    if dp.abs() < eps {
        return Err(PhysError::Invalid("degenerate point set (coplanar)".into()));
    }

    let mut faces: Vec<Face> = Vec::with_capacity(64);
    let centroid = (pts[i0] + pts[i1] + pts[i2] + pts[i3]) / 4.0;
    for [a, b, c] in [[i0, i1, i2], [i0, i1, i3], [i0, i2, i3], [i1, i2, i3]] {
        let mut f = Face::new(pts, a, b, c);
        if f.dist(centroid) > 0.0 {
            f = Face::new(pts, a, c, b);
        }
        faces.push(f);
    }
    let in_hull = [i0, i1, i2, i3];
    for (i, &p) in pts.iter().enumerate() {
        if in_hull.contains(&i) {
            continue;
        }
        assign(&mut faces, i, p, eps);
    }

    let mut nverts = 4;
    let mut visible: Vec<usize> = Vec::new();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut orphans: Vec<usize> = Vec::new();
    while nverts < max_verts {
        // globally farthest outside point
        let mut pick: Option<(usize, usize, f64)> = None;
        for (fi, f) in faces.iter().enumerate().filter(|(_, f)| f.alive) {
            if let Some((pi, d)) = f.best {
                if pick.is_none_or(|(_, _, bd)| d > bd) {
                    pick = Some((fi, pi, d));
                }
            }
        }
        let Some((_, p_idx, _)) = pick else { break };
        let p = pts[p_idx];

        visible.clear();
        edges.clear();
        orphans.clear();
        for (fi, f) in faces.iter_mut().enumerate() {
            if f.alive && f.dist(p) > eps {
                visible.push(fi);
                f.alive = false;
                for k in 0..3 {
                    edges.push((f.v[k], f.v[(k + 1) % 3]));
                }
                orphans.append(&mut f.outside);
                f.best = None;
            }
        }
        edges.sort_unstable();
        let first_new = faces.len();
        for &(a, b) in &edges {
            if edges.binary_search(&(b, a)).is_err() {
                faces.push(Face::new(pts, a, b, p_idx));
            }
        }
        for &oi in &orphans {
            if oi == p_idx {
                continue;
            }
            assign(&mut faces[first_new..], oi, pts[oi], eps);
        }
        nverts += 1;
        // compact dead faces occasionally to keep scans cheap
        if faces.len() > 4 * (faces.iter().filter(|f| f.alive).count() + 8) {
            faces.retain(|f| f.alive);
        }
    }

    // compact into a mesh
    let alive: Vec<&Face> = faces.iter().filter(|f| f.alive).collect();
    let mut remap = vec![usize::MAX; pts.len()];
    let mut mesh = Mesh::default();
    for f in &alive {
        let mut t = [0; 3];
        for (k, &vi) in f.v.iter().enumerate() {
            if remap[vi] == usize::MAX {
                remap[vi] = mesh.verts.len();
                mesh.verts.push(pts[vi]);
            }
            t[k] = remap[vi];
        }
        mesh.tris.push(t);
    }
    let mut max_outside = 0.0f64;
    for &p in pts {
        for f in &alive {
            max_outside = max_outside.max(f.dist(p));
        }
    }
    Ok(HullResult { mesh, max_outside })
}

/// Direction of the parity ray: slightly skewed +X so it avoids edges and vertices.
fn parity_ray_dir() -> Vec3 {
    Vec3::new(1.0, 1.31e-4, 2.17e-4).normalized()
}

/// Point-independent part of the ray/triangle test for one triangle.
#[derive(Debug, Clone, Copy)]
struct RayTri {
    a: Vec3,
    e1: Vec3,
    e2: Vec3,
    h: Vec3,
    inv: f64,
}

/// Precomputes the ray-test data of every triangle the parity ray can test
/// (triangles with a near-zero determinant are skipped, as in the test itself).
fn ray_tris(mesh: &Mesh, dir: Vec3) -> Vec<(RayTri, [f64; 4])> {
    let mut out = Vec::with_capacity(mesh.tris.len());
    for t in &mesh.tris {
        let (a, b, c) = (mesh.verts[t[0]], mesh.verts[t[1]], mesh.verts[t[2]]);
        let e1 = b - a;
        let e2 = c - a;
        let h = dir.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-14 {
            continue;
        }
        let yz = [
            a.y.min(b.y).min(c.y),
            a.y.max(b.y).max(c.y),
            a.z.min(b.z).min(c.z),
            a.z.max(b.z).max(c.z),
        ];
        out.push((
            RayTri {
                a,
                e1,
                e2,
                h,
                inv: 1.0 / det,
            },
            yz,
        ));
    }
    out
}

/// Same arithmetic, in the same order, as the loop body of [`point_inside`].
#[inline]
fn ray_hits(t: &RayTri, dir: Vec3, p: Vec3) -> bool {
    let s = p - t.a;
    let u = s.dot(t.h) * t.inv;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let q = s.cross(t.e1);
    let v = dir.dot(q) * t.inv;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    t.e2.dot(q) * t.inv > 0.0
}

/// Point-in-mesh test by ray parity along a slightly skewed +X ray.
pub fn point_inside(mesh: &Mesh, p: Vec3) -> bool {
    let dir = parity_ray_dir();
    let mut hits = 0;
    for t in &mesh.tris {
        let (a, b, c) = (mesh.verts[t[0]], mesh.verts[t[1]], mesh.verts[t[2]]);
        let e1 = b - a;
        let e2 = c - a;
        let h = dir.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-14 {
            continue;
        }
        let inv = 1.0 / det;
        let s = p - a;
        let u = s.dot(h) * inv;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = s.cross(e1);
        let v = dir.dot(q) * inv;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        if e2.dot(q) * inv > 0.0 {
            hits += 1;
        }
    }
    hits % 2 == 1
}

/// One convex part of a decomposition.
#[derive(Debug, Clone)]
pub struct Part {
    pub hull: Mesh,
    pub voxels: usize,
    /// Voxel volume / hull volume (1.0 = perfectly convex part).
    pub fill: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct DecompParams {
    pub resolution: usize,
    pub min_fill: f64,
    pub max_depth: usize,
    pub max_hull_verts: usize,
}

/// Voxelizes `mesh` at `resolution` cells along the longest axis and splits recursively.
pub fn decompose(mesh: &Mesh, params: DecompParams) -> Result<Vec<Part>> {
    let (lo, hi) = mesh.bounds();
    let ext = hi - lo;
    let longest = ext.x.max(ext.y).max(ext.z);
    if longest <= 0.0 {
        return Err(PhysError::Invalid("mesh has zero extent".into()));
    }
    let cell = longest / params.resolution.max(2) as f64;
    let dims = [
        ((ext.x / cell).ceil() as usize).max(1),
        ((ext.y / cell).ceil() as usize).max(1),
        ((ext.z / cell).ceil() as usize).max(1),
    ];
    // Voxel centers are tested per (y, z) column: only triangles whose y/z
    // bounds reach the column's rays (plus the ray's drift across the mesh and
    // a wide safety margin) can be hit, so the rest are skipped. Each test uses
    // exactly the arithmetic of `point_inside`.
    let dir = parity_ray_dir();
    let tris = ray_tris(mesh, dir);
    let span = ext.x.max(0.0) + longest;
    let margin = 1e-3 * longest;
    let drift_y = dir.y / dir.x * span + margin;
    let drift_z = dir.z / dir.x * span + margin;
    let mut column: Vec<RayTri> = Vec::with_capacity(tris.len());
    let mut inside = vec![false; dims[0] * dims[1] * dims[2]];
    for j in 0..dims[1] {
        for k in 0..dims[2] {
            let c0 = lo + Vec3::new(0.5, j as f64 + 0.5, k as f64 + 0.5) * cell;
            let (y, z) = (c0.y, c0.z);
            column.clear();
            column.extend(
                tris.iter()
                    .filter(|(_, b)| {
                        b[1] >= y - margin
                            && b[0] <= y + drift_y
                            && b[3] >= z - margin
                            && b[2] <= z + drift_z
                    })
                    .map(|(t, _)| *t),
            );
            for i in 0..dims[0] {
                let c = lo + Vec3::new(i as f64 + 0.5, j as f64 + 0.5, k as f64 + 0.5) * cell;
                let hits = column.iter().filter(|t| ray_hits(t, dir, c)).count();
                inside[(i * dims[1] + j) * dims[2] + k] = hits % 2 == 1;
            }
        }
    }
    let mut cells: Vec<[usize; 3]> = Vec::new();
    for i in 0..dims[0] {
        for j in 0..dims[1] {
            for k in 0..dims[2] {
                if inside[(i * dims[1] + j) * dims[2] + k] {
                    cells.push([i, j, k]);
                }
            }
        }
    }
    if cells.is_empty() {
        return Err(PhysError::Invalid(
            "no voxels inside mesh (is it closed?)".into(),
        ));
    }
    let mut parts = Vec::new();
    split(&cells, lo, cell, params, 0, &mut parts)?;
    Ok(parts)
}

fn split(
    cells: &[[usize; 3]],
    origin: Vec3,
    cell: f64,
    params: DecompParams,
    depth: usize,
    out: &mut Vec<Part>,
) -> Result<()> {
    let mut pts = Vec::with_capacity(cells.len() * 8);
    for c in cells {
        for corner in 0..8usize {
            let off = Vec3::new(
                (c[0] + (corner & 1)) as f64,
                (c[1] + ((corner >> 1) & 1)) as f64,
                (c[2] + ((corner >> 2) & 1)) as f64,
            );
            pts.push(origin + off * cell);
        }
    }
    let hull = quickhull(&pts, params.max_hull_verts)?;
    let hull_vol = hull.mesh.signed_volume().max(1e-30);
    let fill = (cells.len() as f64 * cell.powi(3) / hull_vol).min(1.0);
    let (mut lo, mut hi) = ([usize::MAX; 3], [0usize; 3]);
    for c in cells {
        for a in 0..3 {
            lo[a] = lo[a].min(c[a]);
            hi[a] = hi[a].max(c[a]);
        }
    }
    let axis = (0..3).max_by_key(|&a| hi[a] - lo[a]).unwrap_or(0);
    if fill >= params.min_fill || depth >= params.max_depth || hi[axis] == lo[axis] {
        out.push(Part {
            hull: hull.mesh,
            voxels: cells.len(),
            fill,
        });
        return Ok(());
    }
    let mid = (lo[axis] + hi[axis]) / 2;
    let (left, right): (Vec<[usize; 3]>, Vec<[usize; 3]>) =
        cells.iter().partition(|c| c[axis] <= mid);
    split(&left, origin, cell, params, depth + 1, out)?;
    split(&right, origin, cell, params, depth + 1, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube_points() -> Vec<Vec3> {
        let mut v = Vec::new();
        for i in 0..8 {
            v.push(Vec3::new(
                (i & 1) as f64,
                ((i >> 1) & 1) as f64,
                ((i >> 2) & 1) as f64,
            ));
        }
        // interior points must be discarded
        v.push(Vec3::splat(0.5));
        v.push(Vec3::new(0.2, 0.3, 0.7));
        v
    }

    #[test]
    fn cube_hull_has_unit_volume() {
        let h = quickhull(&cube_points(), 100).unwrap();
        assert_eq!(h.mesh.verts.len(), 8);
        assert_eq!(h.mesh.tris.len(), 12);
        assert!((h.mesh.signed_volume() - 1.0).abs() < 1e-9);
        assert!(h.max_outside <= 1e-9);
        assert_eq!(h.mesh.open_edges(), 0);
    }

    #[test]
    fn vertex_limit_leaves_error() {
        let h = quickhull(&cube_points(), 5).unwrap();
        assert_eq!(h.mesh.verts.len(), 5);
        assert!(h.max_outside > 0.1);
    }

    #[test]
    fn coplanar_points_rejected() {
        let pts: Vec<Vec3> = (0..10)
            .map(|i| Vec3::new(i as f64, (i * i) as f64, 0.0))
            .collect();
        assert!(quickhull(&pts, 50).is_err());
    }

    #[test]
    fn decomposition_of_convex_box_is_single_part() {
        let h = quickhull(&cube_points()[..8], 8).unwrap().mesh;
        let parts = decompose(
            &h,
            DecompParams {
                resolution: 6,
                min_fill: 0.9,
                max_depth: 4,
                max_hull_verts: 64,
            },
        )
        .unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].fill > 0.99);
        assert!(point_inside(&h, Vec3::splat(0.5)));
        assert!(!point_inside(&h, Vec3::splat(1.5)));
    }
}
