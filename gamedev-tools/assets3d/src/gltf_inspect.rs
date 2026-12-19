//! glTF statistics: scene-instanced draw calls / triangles / vertices,
//! world-space bounds, materials, texture memory (PNG/JPEG headers parsed
//! for dimensions), animation channels, skins and a per-mesh breakdown,
//! with optional budgets.

use crate::common::{base64_decode, png_dims};
use crate::gltf::{arr, get_usize, Gltf};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct MeshStats {
    pub index: usize,
    pub name: String,
    pub primitives: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub instances: usize,
    pub attributes: Vec<String>,
    pub materials: Vec<Option<usize>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImageStats {
    pub index: usize,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    /// RGBA8 + full mip chain estimate.
    pub gpu_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub nodes: usize,
    pub meshes: usize,
    pub materials: usize,
    pub textures: usize,
    pub images: usize,
    pub animations: usize,
    pub animation_channels: usize,
    pub keyframes: usize,
    pub skins: usize,
    pub joints: usize,
    pub cameras: usize,
    /// Instanced over the default scene (or all root nodes).
    pub draw_calls: usize,
    pub scene_triangles: usize,
    pub scene_vertices: usize,
    pub unique_triangles: usize,
    pub unique_vertices: usize,
    pub buffer_bytes: u64,
    pub texture_bytes: u64,
    pub bounds_min: [f64; 3],
    pub bounds_max: [f64; 3],
    pub mesh_breakdown: Vec<MeshStats>,
    pub image_breakdown: Vec<ImageStats>,
}

type Mat4 = [f64; 16];

const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    // Column-major.
    let mut r = [0.0; 16];
    for c in 0..4 {
        for row in 0..4 {
            r[c * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[c * 4 + k]).sum();
        }
    }
    r
}

fn floats(v: Option<&Value>, n: usize) -> Option<Vec<f64>> {
    let a = v?.as_array()?;
    if a.len() != n {
        return None;
    }
    a.iter().map(Value::as_f64).collect()
}

/// Local transform of a node (matrix or TRS).
pub fn local_matrix(node: &Value) -> Mat4 {
    if let Some(m) = floats(node.get("matrix"), 16) {
        let mut r = [0.0; 16];
        r.copy_from_slice(&m);
        return r;
    }
    let t = floats(node.get("translation"), 3).unwrap_or(vec![0.0; 3]);
    let q = floats(node.get("rotation"), 4).unwrap_or(vec![0.0, 0.0, 0.0, 1.0]);
    let s = floats(node.get("scale"), 3).unwrap_or(vec![1.0; 3]);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let r = [
        1.0 - 2.0 * (y * y + z * z),
        2.0 * (x * y + z * w),
        2.0 * (x * z - y * w),
        2.0 * (x * y - z * w),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z + x * w),
        2.0 * (x * z + y * w),
        2.0 * (y * z - x * w),
        1.0 - 2.0 * (x * x + y * y),
    ];
    [
        r[0] * s[0],
        r[1] * s[0],
        r[2] * s[0],
        0.0,
        r[3] * s[1],
        r[4] * s[1],
        r[5] * s[1],
        0.0,
        r[6] * s[2],
        r[7] * s[2],
        r[8] * s[2],
        0.0,
        t[0],
        t[1],
        t[2],
        1.0,
    ]
}

fn jpeg_dims(d: &[u8]) -> Option<(u32, u32)> {
    if d.len() < 4 || d[0] != 0xFF || d[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = d[i + 1];
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if matches!(m, 0xC0..=0xC3) {
            let h = u16::from_be_bytes([d[i + 5], d[i + 6]]) as u32;
            let w = u16::from_be_bytes([d[i + 7], d[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

fn image_bytes(g: &Gltf, im: &Value) -> Option<Vec<u8>> {
    if let Some(bv) = get_usize(im, "bufferView") {
        let v = arr(&g.json, "bufferViews").get(bv)?;
        let buf = g.buffers.get(get_usize(v, "buffer")?)?.as_ref()?;
        let off = get_usize(v, "byteOffset").unwrap_or(0);
        return buf
            .get(off..off + get_usize(v, "byteLength")?)
            .map(<[u8]>::to_vec);
    }
    let uri = im.get("uri")?.as_str()?;
    if uri.starts_with("data:") {
        return base64_decode(uri.split_once(";base64,")?.1).ok();
    }
    std::fs::read(g.base_dir.join(uri)).ok()
}

fn prim_triangles(g: &Gltf, prim: &Value) -> (usize, usize) {
    let verts = prim
        .get("attributes")
        .and_then(|a| a.get("POSITION"))
        .and_then(Value::as_u64)
        .and_then(|a| arr(&g.json, "accessors").get(a as usize))
        .and_then(|a| get_usize(a, "count"))
        .unwrap_or(0);
    let n = get_usize(prim, "indices")
        .and_then(|i| arr(&g.json, "accessors").get(i))
        .and_then(|a| get_usize(a, "count"))
        .unwrap_or(verts);
    let tris = match get_usize(prim, "mode").unwrap_or(4) {
        4 => n / 3,
        5 | 6 => n.saturating_sub(2),
        _ => 0,
    };
    (verts, tris)
}

pub fn inspect(g: &Gltf) -> Stats {
    let meshes = arr(&g.json, "meshes");
    let nodes = arr(&g.json, "nodes");
    let mut breakdown: Vec<MeshStats> = meshes
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let prims = arr(m, "primitives");
            let mut attrs: Vec<String> = Vec::new();
            let (mut v, mut t) = (0, 0);
            for p in prims {
                let (pv, pt) = prim_triangles(g, p);
                v += pv;
                t += pt;
                if let Some(o) = p.get("attributes").and_then(Value::as_object) {
                    for k in o.keys() {
                        if !attrs.contains(k) {
                            attrs.push(k.clone());
                        }
                    }
                }
            }
            MeshStats {
                index: i,
                name: m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                primitives: prims.len(),
                vertices: v,
                triangles: t,
                instances: 0,
                attributes: attrs,
                materials: prims.iter().map(|p| get_usize(p, "material")).collect(),
            }
        })
        .collect();
    // Scene traversal with world transforms.
    let roots: Vec<usize> = match get_usize(&g.json, "scene")
        .and_then(|s| arr(&g.json, "scenes").get(s))
        .or_else(|| arr(&g.json, "scenes").first())
    {
        Some(s) => arr(s, "nodes")
            .iter()
            .filter_map(Value::as_u64)
            .map(|x| x as usize)
            .collect(),
        None => {
            let mut is_child = vec![false; nodes.len()];
            for n in nodes {
                for c in arr(n, "children").iter().filter_map(Value::as_u64) {
                    if let Some(x) = is_child.get_mut(c as usize) {
                        *x = true;
                    }
                }
            }
            (0..nodes.len()).filter(|&i| !is_child[i]).collect()
        }
    };
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    let (mut draws, mut stris, mut sverts) = (0, 0, 0);
    let mut stack: Vec<(usize, Mat4, usize)> = roots.iter().map(|&r| (r, IDENTITY, 0)).collect();
    while let Some((ni, parent, depth)) = stack.pop() {
        let Some(node) = nodes.get(ni) else { continue };
        if depth > nodes.len() {
            continue; // cycle guard
        }
        let world = mul(&parent, &local_matrix(node));
        if let Some(mi) = get_usize(node, "mesh").filter(|&m| m < meshes.len()) {
            let ms = &mut breakdown[mi];
            ms.instances += 1;
            draws += ms.primitives;
            stris += ms.triangles;
            sverts += ms.vertices;
            for p in arr(&meshes[mi], "primitives") {
                let acc = p
                    .get("attributes")
                    .and_then(|a| a.get("POSITION"))
                    .and_then(Value::as_u64)
                    .and_then(|a| arr(&g.json, "accessors").get(a as usize));
                let (Some(lo), Some(hi)) = (
                    acc.and_then(|a| floats(a.get("min"), 3)),
                    acc.and_then(|a| floats(a.get("max"), 3)),
                ) else {
                    continue;
                };
                for corner in 0..8 {
                    let p = [
                        if corner & 1 == 0 { lo[0] } else { hi[0] },
                        if corner & 2 == 0 { lo[1] } else { hi[1] },
                        if corner & 4 == 0 { lo[2] } else { hi[2] },
                    ];
                    for c in 0..3 {
                        let v = world[c] * p[0]
                            + world[4 + c] * p[1]
                            + world[8 + c] * p[2]
                            + world[12 + c];
                        bmin[c] = bmin[c].min(v);
                        bmax[c] = bmax[c].max(v);
                    }
                }
            }
        }
        for c in arr(node, "children").iter().filter_map(Value::as_u64) {
            stack.push((c as usize, world, depth + 1));
        }
    }
    let images: Vec<ImageStats> = arr(&g.json, "images")
        .iter()
        .enumerate()
        .map(|(i, im)| {
            let data = image_bytes(g, im).unwrap_or_default();
            let (w, h, mime) = if let Some((w, h)) = png_dims(&data) {
                (w, h, "image/png")
            } else if let Some((w, h)) = jpeg_dims(&data) {
                (w, h, "image/jpeg")
            } else {
                (0, 0, "unknown")
            };
            ImageStats {
                index: i,
                width: w,
                height: h,
                mime: mime.to_string(),
                gpu_bytes: (w as u64 * h as u64 * 4 * 4).div_ceil(3),
            }
        })
        .collect();
    let anims = arr(&g.json, "animations");
    let keyframes = anims
        .iter()
        .flat_map(|a| arr(a, "samplers"))
        .filter_map(|s| get_usize(s, "input"))
        .filter_map(|i| arr(&g.json, "accessors").get(i))
        .filter_map(|a| get_usize(a, "count"))
        .sum();
    if bmin[0] > bmax[0] {
        bmin = [0.0; 3];
        bmax = [0.0; 3];
    }
    Stats {
        nodes: nodes.len(),
        meshes: meshes.len(),
        materials: g.count("materials"),
        textures: g.count("textures"),
        images: images.len(),
        animations: anims.len(),
        animation_channels: anims.iter().map(|a| arr(a, "channels").len()).sum(),
        keyframes,
        skins: g.count("skins"),
        joints: arr(&g.json, "skins")
            .iter()
            .map(|s| arr(s, "joints").len())
            .sum(),
        cameras: g.count("cameras"),
        draw_calls: draws,
        scene_triangles: stris,
        scene_vertices: sverts,
        unique_triangles: breakdown.iter().map(|m| m.triangles).sum(),
        unique_vertices: breakdown.iter().map(|m| m.vertices).sum(),
        buffer_bytes: arr(&g.json, "buffers")
            .iter()
            .filter_map(|b| get_usize(b, "byteLength"))
            .sum::<usize>() as u64,
        texture_bytes: images.iter().map(|i| i.gpu_bytes).sum(),
        bounds_min: bmin,
        bounds_max: bmax,
        mesh_breakdown: breakdown,
        image_breakdown: images,
    }
}

/// Optional budgets; any exceeded budget is reported.
#[derive(Clone, Copy, Debug, Default)]
pub struct Budgets {
    pub max_draw_calls: Option<usize>,
    pub max_triangles: Option<usize>,
    pub max_vertices: Option<usize>,
    pub max_texture_mb: Option<f64>,
}

pub fn check_budgets(s: &Stats, b: &Budgets) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(m) = b.max_draw_calls.filter(|&m| s.draw_calls > m) {
        v.push(format!("draw calls {} > {m}", s.draw_calls));
    }
    if let Some(m) = b.max_triangles.filter(|&m| s.scene_triangles > m) {
        v.push(format!("scene triangles {} > {m}", s.scene_triangles));
    }
    if let Some(m) = b.max_vertices.filter(|&m| s.scene_vertices > m) {
        v.push(format!("scene vertices {} > {m}", s.scene_vertices));
    }
    if let Some(m) = b.max_texture_mb {
        let mb = s.texture_bytes as f64 / (1024.0 * 1024.0);
        if mb > m {
            v.push(format!("texture memory {mb:.2} MiB > {m} MiB"));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::{GltfBuilder, TriMesh};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn instanced_counts_and_bounds() {
        let mut b = GltfBuilder::default();
        let m = TriMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let p = b.add_trimesh(&m, None);
        b.push("meshes", json!({"primitives": [p]}));
        b.push("nodes", json!({"children": [1, 2]}));
        b.push("nodes", json!({"mesh": 0, "translation": [10.0, 0.0, 0.0]}));
        b.push("nodes", json!({"mesh": 0, "scale": [2.0, 2.0, 2.0]}));
        b.push("scenes", json!({"nodes": [0]}));
        let g = Gltf::from_bytes(&b.finish(), Path::new(".")).unwrap();
        let s = inspect(&g);
        assert_eq!(s.draw_calls, 2);
        assert_eq!(s.scene_triangles, 2);
        assert_eq!(s.unique_triangles, 1);
        assert_eq!(s.mesh_breakdown[0].instances, 2);
        assert_eq!(s.bounds_max, [11.0, 2.0, 0.0]);
        let over = check_budgets(
            &s,
            &Budgets {
                max_draw_calls: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(over.len(), 1);
    }

    #[test]
    fn rotation_matrix() {
        // 90° about Z: x axis → y axis.
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let m = local_matrix(&json!({"rotation": [0.0, 0.0, s, s]}));
        assert!((m[1] - 1.0).abs() < 1e-9 && m[0].abs() < 1e-9);
    }
}
