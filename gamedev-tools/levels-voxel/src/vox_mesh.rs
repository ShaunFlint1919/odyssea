//! `lvx-vox-mesh`: voxel chunk → mesh by greedy meshing with per-vertex ambient occlusion.
//!
//! A face is emitted where a non-air block borders a non-opaque block of a different type
//! (so water/leaves show against air, but water-water faces vanish). Each face carries a
//! 4-corner AO value (0..=3, from the classic side/side/corner rule) and faces only merge
//! when block type and all four AO values match, so merging never changes the shading.
//! Quads are split into triangles along the diagonal that avoids AO anisotropy.
//!
//! Two implementations with identical output: [`mesh_reference`] (straightforward,
//! bounds-checked lookups) and [`mesh`] (optimized: padded opacity/type volume, per-slice
//! mask reuse, strided index arithmetic). Tests assert they agree.

use std::fmt::Write as _;

use serde::Serialize;

use crate::common::{block, Chunk};

/// One merged quad. `corners` are in winding order (counter-clockwise seen from outside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quad {
    pub corners: [[u32; 3]; 4],
    /// 0..6 = +x, -x, +y, -y, +z, -z.
    pub normal: u8,
    pub block: u8,
    pub ao: [u8; 4],
    /// Triangulate along corners 1-3 instead of 0-2.
    pub flip: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MeshStats {
    pub visible_faces: usize,
    pub quads: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub reduction: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub quads: Vec<Quad>,
    /// Faces before merging (the naive mesh size).
    pub visible_faces: usize,
}

impl Mesh {
    pub fn stats(&self) -> MeshStats {
        MeshStats {
            visible_faces: self.visible_faces,
            quads: self.quads.len(),
            vertices: self.quads.len() * 4,
            triangles: self.quads.len() * 2,
            reduction: if self.visible_faces == 0 {
                0.0
            } else {
                1.0 - self.quads.len() as f64 / self.visible_faces as f64
            },
        }
    }
}

#[inline]
fn face_visible(b: u8, n: u8) -> bool {
    b != block::AIR && !block::is_opaque(n) && n != b
}

#[inline]
fn ao_value(s1: bool, s2: bool, c: bool) -> u8 {
    if s1 && s2 {
        0
    } else {
        3 - s1 as u8 - s2 as u8 - c as u8
    }
}

/// Mask entry: 0 = no face, else `1 << 16 | ao(8 bits) << 8 | block`.
#[inline]
fn key(b: u8, ao: [u8; 4]) -> u32 {
    1 << 16 | ((ao[0] | ao[1] << 2 | ao[2] << 4 | ao[3] << 6) as u32) << 8 | b as u32
}

#[allow(clippy::too_many_arguments)]
fn emit_quad(
    quads: &mut Vec<Quad>,
    d: usize,
    side: usize,
    q: usize,
    i: usize,
    j: usize,
    w: usize,
    h: usize,
    k: u32,
) {
    let (u, v) = ((d + 1) % 3, (d + 2) % 3);
    let mut o = [0u32; 3];
    o[d] = (q + side) as u32;
    o[u] = i as u32;
    o[v] = j as u32;
    let mut du = [0u32; 3];
    du[u] = w as u32;
    let mut dv = [0u32; 3];
    dv[v] = h as u32;
    let add = |a: [u32; 3], b: [u32; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    let aob = (k >> 8) as u8;
    let mut ao = [aob & 3, aob >> 2 & 3, aob >> 4 & 3, aob >> 6 & 3];
    let mut corners = [o, add(o, du), add(add(o, du), dv), add(o, dv)];
    if side == 0 {
        corners.swap(1, 3);
        ao.swap(1, 3);
    }
    let flip = (ao[0] as u16 + ao[2] as u16) < (ao[1] as u16 + ao[3] as u16);
    quads.push(Quad {
        corners,
        normal: (d * 2 + (1 - side)) as u8,
        block: k as u8,
        ao,
        flip,
    });
}

/// Greedy merge of one slice mask (consumed/cleared in place).
#[inline]
fn greedy_slice(
    mask: &mut [u32],
    nu: usize,
    nv: usize,
    mut emit: impl FnMut(usize, usize, usize, usize, u32),
) {
    for j in 0..nv {
        let mut i = 0;
        while i < nu {
            let k = mask[j * nu + i];
            if k == 0 {
                i += 1;
                continue;
            }
            let mut w = 1;
            while i + w < nu && mask[j * nu + i + w] == k {
                w += 1;
            }
            let mut h = 1;
            'grow: while j + h < nv {
                let row = &mask[(j + h) * nu + i..(j + h) * nu + i + w];
                for &m in row {
                    if m != k {
                        break 'grow;
                    }
                }
                h += 1;
            }
            for jj in j..j + h {
                mask[jj * nu + i..jj * nu + i + w].fill(0);
            }
            emit(i, j, w, h, k);
            i += w;
        }
    }
}

/// Reference greedy mesher (simple bounds-checked voxel lookups).
pub fn mesh_reference(c: &Chunk) -> Mesh {
    build_reference(c, true)
}

fn build_reference(c: &Chunk, merge: bool) -> Mesh {
    let dims = [c.sx, c.sy, c.sz];
    let mut quads = Vec::new();
    let mut visible = 0;
    let get = |p: [i64; 3]| c.get(p[0], p[1], p[2]);
    for d in 0..3 {
        let (u, v) = ((d + 1) % 3, (d + 2) % 3);
        let (nu, nv) = (dims[u], dims[v]);
        let mut mask = vec![0u32; nu * nv];
        for side in [1usize, 0] {
            let s: i64 = if side == 1 { 1 } else { -1 };
            for q in 0..dims[d] {
                for j in 0..nv {
                    for i in 0..nu {
                        let mut p = [0i64; 3];
                        p[d] = q as i64;
                        p[u] = i as i64;
                        p[v] = j as i64;
                        let b = get(p);
                        let mut f = p;
                        f[d] += s;
                        let n = get(f);
                        mask[j * nu + i] = if face_visible(b, n) {
                            visible += 1;
                            let op = |du: i64, dv: i64| {
                                let mut x = f;
                                x[u] += du;
                                x[v] += dv;
                                block::is_opaque(get(x))
                            };
                            let mut ao = [0u8; 4];
                            for (k, (du, dv)) in
                                [(-1, -1), (1, -1), (1, 1), (-1, 1)].into_iter().enumerate()
                            {
                                ao[k] = ao_value(op(du, 0), op(0, dv), op(du, dv));
                            }
                            key(b, ao)
                        } else {
                            0
                        };
                    }
                }
                if merge {
                    greedy_slice(&mut mask, nu, nv, |i, j, w, h, k| {
                        emit_quad(&mut quads, d, side, q, i, j, w, h, k)
                    });
                } else {
                    for (idx, &k) in mask.iter().enumerate() {
                        if k != 0 {
                            emit_quad(&mut quads, d, side, q, idx % nu, idx / nu, 1, 1, k);
                        }
                    }
                }
            }
        }
    }
    Mesh {
        quads,
        visible_faces: visible,
    }
}

/// Optimized greedy mesher; output identical to [`mesh_reference`].
///
/// The chunk is copied once into a padded volume (one voxel of air on every side) holding
/// block ids and an opacity byte, so every neighbour and AO lookup is a plain indexed load
/// at a fixed stride offset. Per face the AO needs 8 loads (4 edges, 4 corners) instead of
/// 12 bounds-checked lookups, and the slice mask is allocated once per axis.
pub fn mesh(c: &Chunk) -> Mesh {
    let dims = [c.sx, c.sy, c.sz];
    let (px, pz) = (c.sx + 2, c.sz + 2);
    let py = c.sy + 2;
    let mut blk = vec![block::AIR; px * py * pz];
    for y in 0..c.sy {
        for z in 0..c.sz {
            let src = c.idx(0, y, z);
            let dst = 1 + px * ((z + 1) + pz * (y + 1));
            blk[dst..dst + c.sx].copy_from_slice(&c.blocks[src..src + c.sx]);
        }
    }
    let op: Vec<u8> = blk.iter().map(|&b| block::is_opaque(b) as u8).collect();
    // Padded strides for axes x, y, z.
    let stride = [1usize, px * pz, px];
    let origin = 1 + stride[1] + stride[2];
    let mut quads = Vec::with_capacity(c.len() / 16);
    let mut visible = 0usize;
    let mut mask = Vec::new();
    for d in 0..3 {
        let (u, v) = ((d + 1) % 3, (d + 2) % 3);
        let (nu, nv) = (dims[u], dims[v]);
        let (sd, su, sv) = (stride[d], stride[u], stride[v]);
        mask.clear();
        mask.resize(nu * nv, 0u32);
        for side in [1usize, 0] {
            for q in 0..dims[d] {
                let slice = origin + q * sd;
                let mut any = false;
                for j in 0..nv {
                    let row = slice + j * sv;
                    let mrow = &mut mask[j * nu..(j + 1) * nu];
                    for (i, m) in mrow.iter_mut().enumerate() {
                        let p = row + i * su;
                        let b = blk[p];
                        let f = if side == 1 { p + sd } else { p - sd };
                        let n = blk[f];
                        if b == block::AIR || op[f] != 0 || n == b {
                            *m = 0;
                            continue;
                        }
                        any = true;
                        visible += 1;
                        let (e_un, e_up, e_vn, e_vp) = (
                            op[f - su] != 0,
                            op[f + su] != 0,
                            op[f - sv] != 0,
                            op[f + sv] != 0,
                        );
                        let ao = [
                            ao_value(e_un, e_vn, op[f - su - sv] != 0),
                            ao_value(e_up, e_vn, op[f + su - sv] != 0),
                            ao_value(e_up, e_vp, op[f + su + sv] != 0),
                            ao_value(e_un, e_vp, op[f - su + sv] != 0),
                        ];
                        *m = key(b, ao);
                    }
                }
                if any {
                    greedy_slice(&mut mask, nu, nv, |i, j, w, h, k| {
                        emit_quad(&mut quads, d, side, q, i, j, w, h, k)
                    });
                }
            }
        }
    }
    Mesh {
        quads,
        visible_faces: visible,
    }
}

/// Naive mesh: one quad per visible face (for comparisons and `--naive` output).
pub fn naive(c: &Chunk) -> Mesh {
    build_reference(c, false)
}

/// Wavefront OBJ with per-vertex colours (`v x y z r g b`) shaded by AO.
pub fn to_obj(m: &Mesh, name: &str) -> String {
    let mut s = String::with_capacity(m.quads.len() * 160);
    let _ = writeln!(
        s,
        "# lvx-vox-mesh: {} quads from {} visible faces",
        m.quads.len(),
        m.visible_faces
    );
    let _ = writeln!(s, "o {name}");
    for n in ["1 0 0", "-1 0 0", "0 1 0", "0 -1 0", "0 0 1", "0 0 -1"] {
        let _ = writeln!(s, "vn {n}");
    }
    for q in &m.quads {
        let base = block::color(q.block);
        for (p, &ao) in q.corners.iter().zip(&q.ao) {
            let f = 0.55 + 0.15 * ao as f32;
            let _ = writeln!(
                s,
                "v {} {} {} {:.3} {:.3} {:.3}",
                p[0],
                p[1],
                p[2],
                base[0] as f32 / 255.0 * f,
                base[1] as f32 / 255.0 * f,
                base[2] as f32 / 255.0 * f
            );
        }
    }
    for (i, q) in m.quads.iter().enumerate() {
        let b = i * 4 + 1;
        let n = q.normal + 1;
        let (t1, t2) = if q.flip {
            ([b + 1, b + 2, b + 3], [b + 3, b, b + 1])
        } else {
            ([b, b + 1, b + 2], [b + 2, b + 3, b])
        };
        for t in [t1, t2] {
            let _ = writeln!(s, "f {}//{n} {}//{n} {}//{n}", t[0], t[1], t[2]);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Rng;

    #[test]
    fn single_cube_and_slab_merge() {
        let mut c = Chunk::new(3, 3, 3);
        c.set(1, 1, 1, block::STONE);
        let m = mesh(&c);
        assert_eq!(m.visible_faces, 6);
        assert_eq!(m.quads.len(), 6);
        assert!(m.quads.iter().all(|q| q.ao == [3; 4]));
        let mut slab = Chunk::new(4, 1, 4);
        slab.blocks.fill(block::DIRT);
        let m = mesh(&slab);
        assert_eq!(m.visible_faces, 16 * 2 + 16);
        assert_eq!(m.quads.len(), 6);
        assert_eq!(naive(&slab).quads.len(), m.visible_faces);
    }

    #[test]
    fn ao_darkens_inner_corner_and_impls_agree() {
        // An L-shaped floor with a wall: the floor quad next to the wall gets AO < 3.
        let mut c = Chunk::new(3, 2, 3);
        for z in 0..3 {
            for x in 0..3 {
                c.set(x, 0, z, block::STONE);
            }
        }
        c.set(0, 1, 0, block::STONE);
        let m = mesh(&c);
        assert!(m
            .quads
            .iter()
            .any(|q| q.normal == 2 && q.ao.iter().any(|&a| a < 3)));
        let mut r = Rng::new(4);
        let mut big = Chunk::new(12, 10, 9);
        for b in big.blocks.iter_mut() {
            *b = [
                block::AIR,
                block::STONE,
                block::WATER,
                block::LEAVES,
                block::DIRT,
            ][r.below(5) as usize];
        }
        assert_eq!(mesh(&big), mesh_reference(&big));
        assert_eq!(naive(&big).quads.len(), mesh(&big).visible_faces);
    }
}
