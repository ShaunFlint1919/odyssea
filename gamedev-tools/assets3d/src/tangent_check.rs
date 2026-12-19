//! Normal / tangent-frame validation and repair: unit length,
//! orthogonality, handedness sign, per-triangle handedness consistency
//! against the UV parameterisation, mirrored-UV seams; plus normal and
//! MikkTSpace-style (angle-weighted, per-vertex Gram–Schmidt) tangent
//! generation.

use crate::common::{add, cross, dot, length, normalize, scale, sub, V3};
use crate::gltf::TriMesh;
use serde::Serialize;

/// Area-weighted smooth vertex normals.
pub fn generate_normals(pos: &[V3], idx: &[u32]) -> Vec<V3> {
    let mut n = vec![[0f32; 3]; pos.len()];
    for t in idx.chunks_exact(3) {
        let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
        let fnrm = cross(sub(b, a), sub(c, a)); // length = 2 * area
        for &v in t {
            n[v as usize] = add(n[v as usize], fnrm);
        }
    }
    n.into_iter()
        .map(|v| {
            let u = normalize(v);
            if length(u) == 0.0 {
                [0.0, 0.0, 1.0]
            } else {
                u
            }
        })
        .collect()
}

/// UV-derivative tangent and bitangent of a triangle (unnormalised), and
/// the signed UV area. glTF stores v pointing down the image, while
/// tangent space (and MikkTSpace as used by exporters) has +Y = up, so the
/// v axis is negated: an unmirrored mapping has positive area and w = +1.
fn tri_frame(p: [V3; 3], uv: [[f32; 2]; 3]) -> (V3, V3, f32) {
    let e1 = sub(p[1], p[0]);
    let e2 = sub(p[2], p[0]);
    let (du1, dv1) = (uv[1][0] - uv[0][0], uv[0][1] - uv[1][1]);
    let (du2, dv2) = (uv[2][0] - uv[0][0], uv[0][1] - uv[2][1]);
    let det = du1 * dv2 - du2 * dv1;
    if det.abs() < 1e-20 {
        return ([0.0; 3], [0.0; 3], 0.0);
    }
    let r = 1.0 / det;
    let t = scale(sub(scale(e1, dv2), scale(e2, dv1)), r);
    let b = scale(sub(scale(e2, du1), scale(e1, du2)), r);
    (t, b, det)
}

fn corner_angle(a: V3, b: V3, c: V3) -> f32 {
    let u = normalize(sub(b, a));
    let v = normalize(sub(c, a));
    dot(u, v).clamp(-1.0, 1.0).acos()
}

/// Angle-weighted per-vertex tangents with handedness in `w`.
pub fn generate_tangents(pos: &[V3], nrm: &[V3], uv: &[[f32; 2]], idx: &[u32]) -> Vec<[f32; 4]> {
    let mut tacc = vec![[0f32; 3]; pos.len()];
    let mut bacc = vec![[0f32; 3]; pos.len()];
    for t in idx.chunks_exact(3) {
        let v = [t[0] as usize, t[1] as usize, t[2] as usize];
        let p = [pos[v[0]], pos[v[1]], pos[v[2]]];
        let (tt, bb, _) = tri_frame(p, [uv[v[0]], uv[v[1]], uv[v[2]]]);
        let (tt, bb) = (normalize(tt), normalize(bb));
        for k in 0..3 {
            let w = corner_angle(p[k], p[(k + 1) % 3], p[(k + 2) % 3]);
            tacc[v[k]] = add(tacc[v[k]], scale(tt, w));
            bacc[v[k]] = add(bacc[v[k]], scale(bb, w));
        }
    }
    (0..pos.len())
        .map(|i| {
            let n = nrm[i];
            let mut t = normalize(sub(tacc[i], scale(n, dot(n, tacc[i]))));
            if length(t) == 0.0 {
                // Arbitrary perpendicular for UV-degenerate vertices.
                let a = if n[0].abs() < 0.9 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0]
                };
                t = normalize(cross(a, n));
            }
            let w = if dot(cross(n, t), bacc[i]) < 0.0 {
                -1.0
            } else {
                1.0
            };
            [t[0], t[1], t[2], w]
        })
        .collect()
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FrameReport {
    pub vertices: usize,
    pub triangles: usize,
    pub has_normals: bool,
    pub has_tangents: bool,
    pub has_uvs: bool,
    pub non_finite: usize,
    pub non_unit_normals: usize,
    pub non_unit_tangents: usize,
    pub non_orthogonal: usize,
    pub bad_w: usize,
    /// Triangle corners whose tangent.w disagrees with the UV winding.
    pub handedness_mismatch: usize,
    /// Triangles whose three vertices disagree on tangent.w.
    pub mixed_handedness_tris: usize,
    /// Triangles with mirrored (negative-area) UVs.
    pub mirrored_uv_tris: usize,
    pub degenerate_uv_tris: usize,
    /// Worst |dot(N, T)| found.
    pub max_abs_dot: f32,
}

impl FrameReport {
    pub fn errors(&self) -> usize {
        self.non_finite
            + self.non_unit_normals
            + self.non_unit_tangents
            + self.non_orthogonal
            + self.bad_w
            + self.handedness_mismatch
            + self.mixed_handedness_tris
    }
}

pub fn check(m: &TriMesh, eps: f32) -> FrameReport {
    let mut r = FrameReport {
        vertices: m.positions.len(),
        triangles: m.tri_count(),
        has_normals: m.normals.is_some(),
        has_tangents: m.tangents.is_some(),
        has_uvs: m.uvs.is_some(),
        ..Default::default()
    };
    if let Some(n) = &m.normals {
        for v in n {
            if v.iter().any(|x| !x.is_finite()) {
                r.non_finite += 1;
            } else if (length(*v) - 1.0).abs() > eps {
                r.non_unit_normals += 1;
            }
        }
    }
    if let (Some(n), Some(t)) = (&m.normals, &m.tangents) {
        for (nv, tv) in n.iter().zip(t) {
            let t3 = [tv[0], tv[1], tv[2]];
            if tv.iter().any(|x| !x.is_finite()) {
                r.non_finite += 1;
                continue;
            }
            if (length(t3) - 1.0).abs() > eps {
                r.non_unit_tangents += 1;
            }
            let d = dot(normalize(*nv), normalize(t3)).abs();
            r.max_abs_dot = r.max_abs_dot.max(d);
            if d > eps * 10.0 {
                r.non_orthogonal += 1;
            }
            if tv[3] != 1.0 && tv[3] != -1.0 {
                r.bad_w += 1;
            }
        }
    }
    if let Some(uv) = &m.uvs {
        for t in m.indices.chunks_exact(3) {
            let v = [t[0] as usize, t[1] as usize, t[2] as usize];
            let p = [m.positions[v[0]], m.positions[v[1]], m.positions[v[2]]];
            let (_, b, det) = tri_frame(p, [uv[v[0]], uv[v[1]], uv[v[2]]]);
            if det == 0.0 {
                r.degenerate_uv_tris += 1;
                continue;
            }
            if det < 0.0 {
                r.mirrored_uv_tris += 1;
            }
            if let (Some(n), Some(tg)) = (&m.normals, &m.tangents) {
                let ws: Vec<f32> = v.iter().map(|&i| tg[i][3]).collect();
                if ws.iter().any(|&w| w.signum() != ws[0].signum()) {
                    r.mixed_handedness_tris += 1;
                }
                for &i in &v {
                    let expect = dot(cross(n[i], [tg[i][0], tg[i][1], tg[i][2]]), b);
                    if expect.abs() > 1e-12 && expect.signum() != tg[i][3].signum() {
                        r.handedness_mismatch += 1;
                    }
                }
            }
        }
    }
    r
}

/// Repair a frame in place: normalise normals, regenerate tangents (when
/// `regenerate` or missing) or orthonormalise the existing ones and
/// recompute their sign. Returns false when tangents cannot be built (no UVs).
pub fn fix(m: &mut TriMesh, regenerate: bool) -> bool {
    let normals = match &m.normals {
        Some(n) => n
            .iter()
            .map(|v| {
                let u = normalize(*v);
                if length(u) == 0.0 || u.iter().any(|x| !x.is_finite()) {
                    [0.0, 0.0, 1.0]
                } else {
                    u
                }
            })
            .collect(),
        None => generate_normals(&m.positions, &m.indices),
    };
    m.normals = Some(normals);
    let Some(uv) = &m.uvs else {
        return m.tangents.is_none();
    };
    let n = m.normals.as_ref().expect("set above");
    let fresh = generate_tangents(&m.positions, n, uv, &m.indices);
    match (&mut m.tangents, regenerate) {
        (Some(t), false) => {
            for (i, tv) in t.iter_mut().enumerate() {
                let t3 = [tv[0], tv[1], tv[2]];
                let ortho = normalize(sub(t3, scale(n[i], dot(n[i], t3))));
                let ortho = if length(ortho) == 0.0 || ortho.iter().any(|x| !x.is_finite()) {
                    [fresh[i][0], fresh[i][1], fresh[i][2]]
                } else {
                    ortho
                };
                *tv = [ortho[0], ortho[1], ortho[2], fresh[i][3]];
            }
        }
        _ => m.tangents = Some(fresh),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(mirror: bool) -> TriMesh {
        let u1 = if mirror { 0.0 } else { 1.0 };
        let u0 = 1.0 - u1;
        TriMesh {
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            normals: Some(vec![[0.0, 0.0, 1.0]; 4]),
            tangents: None,
            uvs: Some(vec![[u0, 1.0], [u1, 1.0], [u1, 0.0], [u0, 0.0]]),
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn generated_frames_pass_check() {
        for mirror in [false, true] {
            let mut m = quad(mirror);
            assert!(fix(&mut m, true));
            let t = m.tangents.as_ref().unwrap();
            let expect_x = if mirror { -1.0 } else { 1.0 };
            assert!((t[0][0] - expect_x).abs() < 1e-5, "{:?}", t[0]);
            assert_eq!(t[0][3], if mirror { -1.0 } else { 1.0 });
            let r = check(&m, 1e-3);
            assert_eq!(r.errors(), 0, "{r:?}");
            assert_eq!(r.mirrored_uv_tris, if mirror { 2 } else { 0 });
        }
    }

    #[test]
    fn detects_and_fixes_bad_frames() {
        let mut m = quad(false);
        m.tangents = Some(vec![
            [2.0, 0.0, 0.5, 1.0],
            [1.0, 0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0, 0.3],
            [1.0, 0.0, 0.0, 1.0],
        ]);
        m.normals.as_mut().unwrap()[3] = [0.0, 0.0, 3.0];
        let r = check(&m, 1e-3);
        assert_eq!(r.non_unit_normals, 1);
        assert_eq!(r.non_unit_tangents, 1);
        assert_eq!(r.non_orthogonal, 1);
        assert_eq!(r.bad_w, 1);
        assert!(r.mixed_handedness_tris > 0 && r.handedness_mismatch > 0);
        fix(&mut m, false);
        assert_eq!(check(&m, 1e-3).errors(), 0);
    }

    #[test]
    fn normals_of_flat_quad() {
        let m = quad(false);
        let n = generate_normals(&m.positions, &m.indices);
        assert!(n.iter().all(|v| (v[2] - 1.0).abs() < 1e-6));
    }
}
