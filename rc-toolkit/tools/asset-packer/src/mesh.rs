//! OBJ → `.rcmesh`: triangulation, vertex dedup into an index buffer, and
//! quantization (u16 positions in AABB, i8 normals, u16 UVs in UV-AABB).
//!
//! Layout: `RCMS | v1 | vcount u32 | icount u32 | index_size u8 | flags u8 |
//! aabb_min f32x3 | aabb_max f32x3 | uv_min f32x2 | uv_max f32x2 |
//! vertices (16 B each) | indices | crc32`.

use crate::{MeshSettings, Stats};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::Path;

pub const STRIDE: usize = 16;
const FLAG_UV: u8 = 1;
const FLAG_NORMAL: u8 = 2;

#[derive(Default, Debug)]
pub struct ObjMesh {
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub normals: Vec<[f32; 3]>,
    /// Triangles as (pos, uv, normal) index triples; usize::MAX = absent.
    pub corners: Vec<[usize; 3]>,
}

fn resolve(idx: &str, len: usize, line: usize) -> Result<usize> {
    if idx.is_empty() {
        return Ok(usize::MAX);
    }
    let i: i64 = idx
        .parse()
        .with_context(|| format!("line {line}: bad index '{idx}'"))?;
    let r = if i < 0 { len as i64 + i } else { i - 1 };
    if r < 0 || r as usize >= len {
        bail!("line {line}: index {i} out of range (have {len})");
    }
    Ok(r as usize)
}

pub fn parse_obj(text: &str) -> Result<ObjMesh> {
    let mut m = ObjMesh::default();
    let mut poly: Vec<[usize; 3]> = Vec::with_capacity(8);
    for (ln, line) in text.lines().enumerate() {
        let line_no = ln + 1;
        let mut it = line.split_whitespace();
        let Some(tag) = it.next() else { continue };
        let mut nums = || -> Result<Vec<f32>> {
            it.by_ref()
                .map(|t| {
                    t.parse::<f32>()
                        .with_context(|| format!("line {line_no}: bad number '{t}'"))
                })
                .collect()
        };
        match tag {
            "v" => {
                let v = nums()?;
                if v.len() < 3 {
                    bail!("line {line_no}: vertex needs 3 components");
                }
                m.positions.push([v[0], v[1], v[2]]);
            }
            "vt" => {
                let v = nums()?;
                if v.len() < 2 {
                    bail!("line {line_no}: uv needs 2 components");
                }
                m.uvs.push([v[0], v[1]]);
            }
            "vn" => {
                let v = nums()?;
                if v.len() < 3 {
                    bail!("line {line_no}: normal needs 3 components");
                }
                m.normals.push([v[0], v[1], v[2]]);
            }
            "f" => {
                poly.clear();
                for tok in it {
                    let mut parts = tok.split('/');
                    let p = resolve(parts.next().unwrap_or(""), m.positions.len(), line_no)?;
                    if p == usize::MAX {
                        bail!("line {line_no}: face corner without position");
                    }
                    let t = resolve(parts.next().unwrap_or(""), m.uvs.len(), line_no)?;
                    let n = resolve(parts.next().unwrap_or(""), m.normals.len(), line_no)?;
                    poly.push([p, t, n]);
                }
                if poly.len() < 3 {
                    bail!("line {line_no}: face with {} corners", poly.len());
                }
                for k in 1..poly.len() - 1 {
                    m.corners
                        .extend_from_slice(&[poly[0], poly[k], poly[k + 1]]);
                }
            }
            _ => {} // o, g, s, usemtl, mtllib... ignored
        }
    }
    if m.corners.is_empty() {
        bail!("mesh has no faces");
    }
    Ok(m)
}

fn q16(v: f32, lo: f32, hi: f32) -> u16 {
    let span = hi - lo;
    if span <= 0.0 {
        return 0;
    }
    (((v - lo) / span).clamp(0.0, 1.0) * 65535.0).round() as u16
}

pub struct Packed {
    pub bytes: Vec<u8>,
    pub vertex_count: usize,
    pub index_count: usize,
}

pub fn pack(m: &ObjMesh, _s: &MeshSettings) -> Packed {
    // Dedup identical corners into shared vertices.
    let mut map: HashMap<[usize; 3], u32> = HashMap::with_capacity(m.corners.len());
    let mut verts: Vec<[usize; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::with_capacity(m.corners.len());
    for c in &m.corners {
        let id = *map.entry(*c).or_insert_with(|| {
            verts.push(*c);
            (verts.len() - 1) as u32
        });
        indices.push(id);
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let (mut ulo, mut uhi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for v in &verts {
        let p = m.positions[v[0]];
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
        if v[1] != usize::MAX {
            let t = m.uvs[v[1]];
            for k in 0..2 {
                ulo[k] = ulo[k].min(t[k]);
                uhi[k] = uhi[k].max(t[k]);
            }
        }
    }
    let has_uv = verts.iter().any(|v| v[1] != usize::MAX);
    let has_n = verts.iter().any(|v| v[2] != usize::MAX);
    if !has_uv {
        ulo = [0.0; 2];
        uhi = [0.0; 2];
    }
    let index_size: u8 = if verts.len() <= u16::MAX as usize {
        2
    } else {
        4
    };
    let mut w = rc_core::binio::Writer::with_capacity(
        64 + verts.len() * STRIDE + indices.len() * index_size as usize,
    );
    w.bytes(b"RCMS");
    w.u16(1);
    w.u32(verts.len() as u32);
    w.u32(indices.len() as u32);
    w.u8(index_size);
    w.u8(if has_uv { FLAG_UV } else { 0 } | if has_n { FLAG_NORMAL } else { 0 });
    for v in lo
        .iter()
        .chain(hi.iter())
        .chain(ulo.iter())
        .chain(uhi.iter())
    {
        w.f32(*v);
    }
    for v in &verts {
        let p = m.positions[v[0]];
        for k in 0..3 {
            w.u16(q16(p[k], lo[k], hi[k]));
        }
        let n = if v[2] != usize::MAX {
            m.normals[v[2]]
        } else {
            [0.0, 0.0, 1.0]
        };
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
        for c in n {
            w.u8(((c / len) * 127.0).round().clamp(-127.0, 127.0) as i8 as u8);
        }
        w.u8(0);
        let t = if v[1] != usize::MAX {
            m.uvs[v[1]]
        } else {
            [0.0; 2]
        };
        w.u16(q16(t[0], ulo[0], uhi[0]));
        w.u16(q16(t[1], ulo[1], uhi[1]));
        w.u16(0); // pad to 16-byte stride
    }
    for i in &indices {
        if index_size == 2 {
            w.u16(*i as u16);
        } else {
            w.u32(*i);
        }
    }
    Packed {
        bytes: w.finish_with_crc(),
        vertex_count: verts.len(),
        index_count: indices.len(),
    }
}

pub fn process(path: &Path, s: &MeshSettings) -> Result<(Vec<u8>, Stats)> {
    let text = std::fs::read_to_string(path)?;
    let m = parse_obj(&text).with_context(|| format!("parsing {}", path.display()))?;
    let packed = pack(&m, s);
    let index_size = if packed.vertex_count <= u16::MAX as usize {
        2
    } else {
        4
    };
    Ok((
        packed.bytes.clone(),
        Stats {
            source_bytes: text.len() as u64,
            output_bytes: packed.bytes.len() as u64,
            // Naive loader: non-indexed f32 position+normal+uv (32 B/corner).
            mem_before: m.corners.len() as u64 * 32,
            mem_after: (packed.vertex_count * STRIDE + packed.index_count * index_size) as u64,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_dedups_to_four_vertices() {
        let obj = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1 4/4/1\n";
        let m = parse_obj(obj).unwrap();
        assert_eq!(m.corners.len(), 6);
        let p = pack(&m, &MeshSettings::default());
        assert_eq!(p.vertex_count, 4);
        assert_eq!(p.index_count, 6);
    }

    #[test]
    fn reports_bad_index_with_line() {
        let err = parse_obj("v 0 0 0\nf 1 2 3\n").unwrap_err().to_string();
        assert!(err.contains("line 2"), "{err}");
    }
}
