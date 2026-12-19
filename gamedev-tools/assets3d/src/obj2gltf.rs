//! Wavefront OBJ + MTL → glTF 2.0 binary (GLB) converter: polygon fan
//! triangulation, negative indices, per-material primitives with vertex
//! de-duplication, smooth normal generation and angle-weighted tangents,
//! MTL → PBR metallic-roughness material mapping.

use crate::common::{A3dError, Result, V3};
use crate::gltf::{GltfBuilder, TriMesh};
use crate::tangent_check::{generate_normals, generate_tangents};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjMaterial {
    pub name: String,
    pub kd: [f32; 3],
    pub ke: [f32; 3],
    pub d: f32,
    pub ns: f32,
    pub map_kd: Option<String>,
    pub map_bump: Option<String>,
}

/// One face corner: (position, uv, normal) as resolved 0-based indices.
type Corner = (u32, Option<u32>, Option<u32>);

#[derive(Clone, Debug, Default)]
pub struct ObjGroup {
    pub material: Option<String>,
    pub triangles: Vec<[Corner; 3]>,
}

#[derive(Clone, Debug, Default)]
pub struct ObjModel {
    pub positions: Vec<V3>,
    pub uvs: Vec<[f32; 2]>,
    pub normals: Vec<V3>,
    pub groups: Vec<ObjGroup>,
    pub mtllibs: Vec<String>,
    pub warnings: Vec<String>,
}

fn parse_floats<const N: usize>(parts: &[&str], line: usize, min: usize) -> Result<[f32; N]> {
    let mut out = [0f32; N];
    if parts.len() < min {
        return Err(A3dError::parse(
            format!("OBJ line {line}"),
            format!("expected at least {min} numbers"),
        ));
    }
    for (i, p) in parts.iter().take(N).enumerate() {
        out[i] = p.parse().map_err(|_| {
            A3dError::parse(format!("OBJ line {line}"), format!("bad number '{p}'"))
        })?;
    }
    Ok(out)
}

fn resolve(tok: &str, len: usize, line: usize, what: &str) -> Result<u32> {
    let i: i64 = tok.parse().map_err(|_| {
        A3dError::parse(
            format!("OBJ line {line}"),
            format!("bad {what} index '{tok}'"),
        )
    })?;
    let r = if i > 0 { i - 1 } else { len as i64 + i };
    if i == 0 || r < 0 || r >= len as i64 {
        return Err(A3dError::parse(
            format!("OBJ line {line}"),
            format!("{what} index {i} out of range (have {len})"),
        ));
    }
    Ok(r as u32)
}

pub fn parse_obj(text: &str) -> Result<ObjModel> {
    let mut m = ObjModel::default();
    let mut current = ObjGroup::default();
    let mut unsupported: HashMap<String, usize> = HashMap::new();
    for (ln, raw) in text.lines().enumerate() {
        let line = ln + 1;
        let l = raw.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let mut it = l.split_whitespace();
        let key = it.next().unwrap_or("");
        let parts: Vec<&str> = it.collect();
        match key {
            "v" => {
                let p = parse_floats::<3>(&parts, line, 3)?;
                m.positions.push(p);
            }
            "vt" => {
                let t = parse_floats::<2>(&parts, line, 1)?;
                m.uvs.push(t);
            }
            "vn" => m.normals.push(parse_floats::<3>(&parts, line, 3)?),
            "f" => {
                if parts.len() < 3 {
                    return Err(A3dError::parse(
                        format!("OBJ line {line}"),
                        "face needs >= 3 vertices",
                    ));
                }
                let mut corners: Vec<Corner> = Vec::with_capacity(parts.len());
                for p in &parts {
                    let mut s = p.split('/');
                    let v = resolve(s.next().unwrap_or(""), m.positions.len(), line, "vertex")?;
                    let vt = match s.next() {
                        Some(t) if !t.is_empty() => {
                            Some(resolve(t, m.uvs.len(), line, "texcoord")?)
                        }
                        _ => None,
                    };
                    let vn = match s.next() {
                        Some(t) if !t.is_empty() => {
                            Some(resolve(t, m.normals.len(), line, "normal")?)
                        }
                        _ => None,
                    };
                    corners.push((v, vt, vn));
                }
                for i in 2..corners.len() {
                    current
                        .triangles
                        .push([corners[0], corners[i - 1], corners[i]]);
                }
            }
            "usemtl" => {
                let name = parts.first().map(|s| s.to_string());
                if !current.triangles.is_empty() {
                    m.groups.push(std::mem::take(&mut current));
                }
                current.material = name;
            }
            "mtllib" => m.mtllibs.extend(parts.iter().map(|s| s.to_string())),
            "o" | "g" | "s" => {}
            other => *unsupported.entry(other.to_string()).or_default() += 1,
        }
    }
    if !current.triangles.is_empty() {
        m.groups.push(current);
    }
    let mut keys: Vec<_> = unsupported.into_iter().collect();
    keys.sort();
    for (k, n) in keys {
        m.warnings.push(format!("ignored {n} '{k}' statement(s)"));
    }
    if m.groups.is_empty() {
        return Err(A3dError::parse("OBJ", "no faces"));
    }
    Ok(m)
}

pub fn parse_mtl(text: &str) -> Result<Vec<ObjMaterial>> {
    let mut out: Vec<ObjMaterial> = Vec::new();
    for (ln, raw) in text.lines().enumerate() {
        let l = raw.split('#').next().unwrap_or("").trim();
        let mut it = l.split_whitespace();
        let Some(key) = it.next() else { continue };
        let parts: Vec<&str> = it.collect();
        if key == "newmtl" {
            out.push(ObjMaterial {
                name: parts.join(" "),
                kd: [0.8; 3],
                d: 1.0,
                ns: 10.0,
                ..Default::default()
            });
            continue;
        }
        let Some(m) = out.last_mut() else {
            return Err(A3dError::parse(
                format!("MTL line {}", ln + 1),
                "statement before newmtl",
            ));
        };
        let num = |i: usize| -> Result<f32> {
            parts.get(i).and_then(|s| s.parse().ok()).ok_or_else(|| {
                A3dError::parse(format!("MTL line {}", ln + 1), format!("bad '{key}' value"))
            })
        };
        match key {
            "Kd" => m.kd = [num(0)?, num(1)?, num(2)?],
            "Ke" => m.ke = [num(0)?, num(1)?, num(2)?],
            "d" => m.d = num(0)?,
            "Tr" => m.d = 1.0 - num(0)?,
            "Ns" => m.ns = num(0)?,
            "map_Kd" => m.map_kd = parts.last().map(|s| s.to_string()),
            "map_bump" | "bump" | "norm" => m.map_bump = parts.last().map(|s| s.to_string()),
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug)]
pub struct ConvertOptions {
    /// OBJ has v=0 at the bottom; glTF at the top.
    pub flip_v: bool,
    pub tangents: bool,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        ConvertOptions {
            flip_v: true,
            tangents: true,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ConvertReport {
    pub primitives: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub materials: usize,
    pub generated_normals: usize,
    pub generated_tangents: usize,
    pub missing_materials: Vec<String>,
    pub warnings: Vec<String>,
}

/// Build one de-duplicated TriMesh per group.
pub fn group_mesh(m: &ObjModel, g: &ObjGroup, opts: ConvertOptions) -> (TriMesh, bool) {
    let mut map: HashMap<Corner, u32> = HashMap::new();
    let mut t = TriMesh::default();
    let has_uv = g
        .triangles
        .iter()
        .all(|tri| tri.iter().all(|c| c.1.is_some()));
    let has_n = g
        .triangles
        .iter()
        .all(|tri| tri.iter().all(|c| c.2.is_some()));
    let mut uvs = Vec::new();
    let mut nrm = Vec::new();
    for tri in &g.triangles {
        for &c in tri {
            let next = t.positions.len() as u32;
            let id = *map.entry(c).or_insert_with(|| {
                t.positions.push(m.positions[c.0 as usize]);
                if has_uv {
                    let uv = m.uvs[c.1.unwrap_or(0) as usize];
                    uvs.push([uv[0], if opts.flip_v { 1.0 - uv[1] } else { uv[1] }]);
                }
                if has_n {
                    nrm.push(crate::common::normalize(
                        m.normals[c.2.unwrap_or(0) as usize],
                    ));
                }
                next
            });
            t.indices.push(id);
        }
    }
    let generated = !has_n;
    t.normals = Some(if has_n {
        nrm
    } else {
        generate_normals(&t.positions, &t.indices)
    });
    if has_uv {
        if opts.tangents {
            let n = t.normals.as_ref().expect("set above");
            t.tangents = Some(generate_tangents(&t.positions, n, &uvs, &t.indices));
        }
        t.uvs = Some(uvs);
    }
    (t, generated)
}

pub fn convert(
    m: &ObjModel,
    mats: &[ObjMaterial],
    opts: ConvertOptions,
) -> Result<(Vec<u8>, ConvertReport)> {
    let mut b = GltfBuilder::new("gdt-assets3d a3d-obj2gltf");
    let mut report = ConvertReport {
        primitives: 0,
        vertices: 0,
        triangles: 0,
        materials: 0,
        generated_normals: 0,
        generated_tangents: 0,
        missing_materials: Vec::new(),
        warnings: m.warnings.clone(),
    };
    let mut mat_index: HashMap<String, usize> = HashMap::new();
    let mut tex_index: HashMap<String, usize> = HashMap::new();
    let mut texture = |b: &mut GltfBuilder, uri: &str| -> usize {
        *tex_index.entry(uri.to_string()).or_insert_with(|| {
            if b.json.get("samplers").is_none() {
                b.push(
                    "samplers",
                    json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}),
                );
            }
            let img = b.push("images", json!({ "uri": uri }));
            b.push("textures", json!({"source": img, "sampler": 0}))
        })
    };
    let mut prims = Vec::new();
    for g in &m.groups {
        let mat = match &g.material {
            Some(name) => match mat_index.get(name) {
                Some(&i) => Some(i),
                None => match mats.iter().find(|x| &x.name == name) {
                    Some(om) => {
                        let mut pbr = json!({
                            "baseColorFactor": [om.kd[0], om.kd[1], om.kd[2], om.d.clamp(0.0, 1.0)],
                            "metallicFactor": 0.0,
                            "roughnessFactor": (2.0 / (om.ns.max(0.0) + 2.0)).sqrt(),
                        });
                        if let Some(map) = &om.map_kd {
                            pbr["baseColorTexture"] = json!({"index": texture(&mut b, map)});
                        }
                        let mut mj = json!({"name": om.name, "pbrMetallicRoughness": pbr});
                        if om.d < 1.0 {
                            mj["alphaMode"] = json!("BLEND");
                        }
                        if om.ke.iter().any(|&x| x > 0.0) {
                            mj["emissiveFactor"] = json!(om.ke.map(|x| x.clamp(0.0, 1.0)));
                        }
                        if let Some(map) = &om.map_bump {
                            mj["normalTexture"] = json!({"index": texture(&mut b, map)});
                        }
                        let i = b.push("materials", mj);
                        mat_index.insert(name.clone(), i);
                        Some(i)
                    }
                    None => {
                        if !report.missing_materials.contains(name) {
                            report.missing_materials.push(name.clone());
                        }
                        None
                    }
                },
            },
            None => None,
        };
        let (t, gen_n) = group_mesh(m, g, opts);
        report.primitives += 1;
        report.vertices += t.positions.len();
        report.triangles += t.tri_count();
        if gen_n {
            report.generated_normals += t.positions.len();
        }
        if t.tangents.is_some() {
            report.generated_tangents += t.positions.len();
        }
        prims.push(b.add_trimesh(&t, mat));
    }
    report.materials = mat_index.len();
    b.push("meshes", json!({"name": "obj", "primitives": prims}));
    b.push("nodes", json!({"mesh": 0, "name": "obj"}));
    b.push("scenes", json!({"nodes": [0]}));
    b.json.insert("scene".into(), json!(0));
    Ok((b.finish(), report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::Gltf;
    use crate::gltf_validate::{validate, Severity};
    use std::path::Path;

    const CUBE_FACE: &str = "mtllib m.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl red\nf 1/1 2/2 3/3 4/4\nusemtl missing\nf -4/-4 -2/-2 -1/-1\n";

    #[test]
    fn converts_quad_with_materials() {
        let m = parse_obj(CUBE_FACE).unwrap();
        assert_eq!(m.groups.len(), 2);
        assert_eq!(m.groups[0].triangles.len(), 2);
        let mats = parse_mtl("newmtl red\nKd 1 0 0\nNs 100\nd 0.5\nmap_Kd red.png\n").unwrap();
        let (glb, rep) = convert(&m, &mats, ConvertOptions::default()).unwrap();
        assert_eq!(rep.triangles, 3);
        assert_eq!(rep.missing_materials, vec!["missing".to_string()]);
        assert_eq!(rep.generated_normals, 4 + 3);
        let g = Gltf::from_bytes(&glb, Path::new(".")).unwrap();
        let errs: Vec<_> = validate(&g)
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "{errs:?}");
        let t = g.tri_mesh(0, 0).unwrap();
        assert_eq!(t.positions.len(), 4);
        assert_eq!(t.uvs.unwrap()[0], [0.0, 1.0]); // flipped v
        assert!(t.tangents.is_some());
    }

    #[test]
    fn rejects_bad_indices() {
        let e = parse_obj("v 0 0 0\nv 1 0 0\nf 1 2 3\n").unwrap_err();
        assert!(e.to_string().contains("line 3"), "{e}");
        assert!(parse_obj("v 0 0 x\n").is_err());
        assert!(parse_mtl("Kd 1 1 1\n").is_err());
    }
}
