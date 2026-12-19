//! glTF optimiser: prunes unreachable nodes and unused resources, merges
//! duplicate materials, welds bit-identical vertices, reorders triangles
//! for the post-transform cache (Forsyth) and vertices for fetch locality,
//! optionally quantises attributes (KHR_mesh_quantization), and rewrites a
//! compact single-buffer GLB. The written file is re-read and its geometry
//! compared against the input.

use crate::common::{A3dError, Result};
use crate::gltf::{
    arr, get_usize, type_name, Gltf, GltfBuilder, ARRAY_BUFFER, BYTE, FLOAT, SHORT, UNSIGNED_BYTE,
    UNSIGNED_SHORT,
};
use crate::vcache::{analyze_fifo, fetch_remap, forsyth};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct OptimizeOptions {
    pub prune: bool,
    pub dedup_materials: bool,
    pub weld: bool,
    pub reorder: bool,
    pub quantize: bool,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        OptimizeOptions {
            prune: true,
            dedup_materials: true,
            weld: true,
            reorder: true,
            quantize: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Counts {
    pub nodes: usize,
    pub meshes: usize,
    pub materials: usize,
    pub textures: usize,
    pub images: usize,
    pub accessors: usize,
    pub buffer_views: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub bytes: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct OptimizeReport {
    pub before: Counts,
    pub after: Counts,
    pub materials_merged: usize,
    pub vertices_welded: usize,
    pub acmr_before: f64,
    pub acmr_after: f64,
    pub quantized: bool,
    pub geometry_preserved: bool,
    pub max_normal_error_deg: f32,
    pub notes: Vec<String>,
}

fn counts(g: &Gltf, bytes: usize) -> Counts {
    let mut c = Counts {
        nodes: g.count("nodes"),
        meshes: g.count("meshes"),
        materials: g.count("materials"),
        textures: g.count("textures"),
        images: g.count("images"),
        accessors: g.count("accessors"),
        buffer_views: g.count("bufferViews"),
        bytes,
        ..Default::default()
    };
    for (m, p) in g.primitives() {
        if let Ok(t) = g.tri_mesh(m, p) {
            c.vertices += t.positions.len();
            c.triangles += t.tri_count();
        }
    }
    c
}

/// Remap table: old index → new index (None when dropped).
struct Remap(Vec<Option<usize>>);

impl Remap {
    fn from_keep(keep: &[bool]) -> Remap {
        let mut next = 0;
        Remap(
            keep.iter()
                .map(|&k| {
                    if k {
                        next += 1;
                        Some(next - 1)
                    } else {
                        None
                    }
                })
                .collect(),
        )
    }
    fn get(&self, v: Option<&Value>) -> Option<usize> {
        v.and_then(Value::as_u64)
            .and_then(|i| self.0.get(i as usize).copied().flatten())
    }
}

fn visit_texture_refs(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    if let Some(obj) = v.as_object_mut() {
        for (k, x) in obj.iter_mut() {
            if k.ends_with("Texture") {
                if let Some(i) = x.get_mut("index") {
                    f(i);
                }
            }
            visit_texture_refs(x, f);
        }
    }
}

/// Decoded vertex attribute.
struct Attr {
    name: String,
    comps: usize,
    ct: u32,
    normalized: bool,
    data: Vec<f32>,
}

fn encode_attr(a: &Attr, ct: u32, normalized: bool, order: &[u32]) -> (Vec<u8>, usize) {
    let cs = crate::gltf::component_size(ct).unwrap_or(4);
    let elem = a.comps * cs;
    let stride = elem.div_ceil(4) * 4;
    let mut out = vec![0u8; stride * order.len()];
    for (e, &src) in order.iter().enumerate() {
        for c in 0..a.comps {
            let v = a.data[src as usize * a.comps + c];
            let o = e * stride + c * cs;
            match ct {
                FLOAT => out[o..o + 4].copy_from_slice(&v.to_le_bytes()),
                UNSIGNED_BYTE => {
                    out[o] =
                        if normalized { (v * 255.0).round() } else { v }.clamp(0.0, 255.0) as u8
                }
                BYTE => {
                    out[o] = (if normalized { (v * 127.0).round() } else { v }.clamp(-127.0, 127.0)
                        as i8) as u8
                }
                UNSIGNED_SHORT => {
                    let x = if normalized { (v * 65535.0).round() } else { v }.clamp(0.0, 65535.0)
                        as u16;
                    out[o..o + 2].copy_from_slice(&x.to_le_bytes())
                }
                SHORT => {
                    let x = if normalized { (v * 32767.0).round() } else { v }
                        .clamp(-32767.0, 32767.0) as i16;
                    out[o..o + 2].copy_from_slice(&x.to_le_bytes())
                }
                _ => out[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes()),
            }
        }
    }
    (out, stride)
}

/// Copy an accessor verbatim (densified, tightly packed) into the builder.
fn copy_accessor(g: &Gltf, b: &mut GltfBuilder, i: usize) -> Result<usize> {
    let info = g.accessor(i)?;
    let src = &arr(&g.json, "accessors")[i];
    let has_sparse = src.get("sparse").is_some();
    let bytes = match g.accessor_loc(i, &info)? {
        Some(loc) if !has_sparse => {
            let data = g.buffers[loc.buffer].as_deref().unwrap_or(&[]);
            let mut out = Vec::with_capacity(info.elem_size * info.count);
            for e in 0..info.count {
                let s = loc.start + e * loc.stride;
                out.extend_from_slice(&data[s..s + info.elem_size]);
            }
            out
        }
        _ => {
            if info.component_type != FLOAT {
                return Err(A3dError::invalid(format!(
                    "accessor {i}: sparse/implicit non-float accessors are not supported"
                )));
            }
            let (d, _) = g.read_f32(i)?;
            d.iter().flat_map(|v| v.to_le_bytes()).collect()
        }
    };
    let view = b.add_view(&bytes, None, None);
    let mut a = json!({
        "bufferView": view,
        "componentType": info.component_type,
        "count": info.count,
        "type": info.type_str,
    });
    for k in ["normalized", "min", "max", "name"] {
        if let Some(v) = src.get(k) {
            a[k] = v.clone();
        }
    }
    Ok(b.push("accessors", a))
}

struct PrimOut {
    json: Value,
    welded: usize,
    acmr_before: f64,
    acmr_after: f64,
    tris: usize,
}

/// Weld bit-identical vertices; returns remap old → representative.
fn weld(attrs: &[Attr], n: usize) -> Vec<u32> {
    let stride: usize = attrs.iter().map(|a| a.comps).sum();
    let mut keys = vec![0u32; n * stride];
    for v in 0..n {
        let mut o = v * stride;
        for a in attrs {
            for c in 0..a.comps {
                let x = a.data[v * a.comps + c];
                keys[o] = if x == 0.0 { 0 } else { x.to_bits() };
                o += 1;
            }
        }
    }
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_unstable_by(|&x, &y| {
        let (x, y) = (x as usize, y as usize);
        keys[x * stride..(x + 1) * stride]
            .cmp(&keys[y * stride..(y + 1) * stride])
            .then(x.cmp(&y))
    });
    let mut remap = vec![0u32; n];
    let mut rep = 0usize;
    for (k, &v) in order.iter().enumerate() {
        let v = v as usize;
        if k == 0 || keys[v * stride..(v + 1) * stride] != keys[rep * stride..(rep + 1) * stride] {
            rep = v;
        }
        remap[v] = rep as u32;
    }
    remap
}

fn process_primitive(
    g: &Gltf,
    b: &mut GltfBuilder,
    mesh: usize,
    prim: &Value,
    pi: usize,
    mat: Option<usize>,
    opts: OptimizeOptions,
) -> Result<PrimOut> {
    let mode = get_usize(prim, "mode").unwrap_or(4);
    let attrs_json = prim
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            A3dError::invalid(format!("meshes[{mesh}].primitives[{pi}]: no attributes"))
        })?;
    let simple = matches!(mode, 4..=6)
        && prim.get("targets").is_none()
        && attrs_json.contains_key("POSITION");
    let mut out = json!({});
    if let Some(m) = mat {
        out["material"] = json!(m);
    }
    if !simple {
        let mut attrs = Map::new();
        for (k, v) in attrs_json {
            let i = v.as_u64().unwrap_or(0) as usize;
            attrs.insert(k.clone(), json!(copy_accessor(g, b, i)?));
        }
        out["attributes"] = Value::Object(attrs);
        if let Some(i) = get_usize(prim, "indices") {
            out["indices"] = json!(copy_accessor(g, b, i)?);
        }
        if let Some(t) = prim.get("targets").and_then(Value::as_array) {
            let mut nt = Vec::new();
            for tgt in t {
                let mut m = Map::new();
                for (k, v) in tgt.as_object().into_iter().flatten() {
                    m.insert(
                        k.clone(),
                        json!(copy_accessor(g, b, v.as_u64().unwrap_or(0) as usize)?),
                    );
                }
                nt.push(Value::Object(m));
            }
            out["targets"] = json!(nt);
        }
        out["mode"] = json!(mode);
        return Ok(PrimOut {
            json: out,
            welded: 0,
            acmr_before: 0.0,
            acmr_after: 0.0,
            tris: 0,
        });
    }
    let mut attrs: Vec<Attr> = Vec::new();
    let mut names: Vec<&String> = attrs_json.keys().collect();
    names.sort();
    for name in names {
        let i = attrs_json[name].as_u64().unwrap_or(0) as usize;
        let info = g.accessor(i)?;
        let (data, comps) = g.read_f32(i)?;
        attrs.push(Attr {
            name: name.clone(),
            comps,
            ct: info.component_type,
            normalized: info.normalized,
            data,
        });
    }
    let n = attrs[0].data.len() / attrs[0].comps;
    if attrs.iter().any(|a| a.data.len() / a.comps != n) {
        return Err(A3dError::invalid(format!(
            "meshes[{mesh}].primitives[{pi}]: attribute counts differ"
        )));
    }
    let mut indices = g.primitive_indices(mesh, pi, n)?;
    if let Some(&bad) = indices.iter().find(|&&i| i as usize >= n) {
        return Err(A3dError::invalid(format!(
            "meshes[{mesh}].primitives[{pi}]: index {bad} out of range"
        )));
    }
    let acmr_before = analyze_fifo(&indices, n, 16).acmr;
    let mut welded = 0;
    if opts.weld {
        let remap = weld(&attrs, n);
        welded = remap
            .iter()
            .enumerate()
            .filter(|&(i, &r)| r as usize != i)
            .count();
        for i in &mut indices {
            *i = remap[*i as usize];
        }
    }
    if opts.reorder {
        indices = forsyth(&indices, n);
    }
    let (new_idx, remap, new_n) = fetch_remap(&indices, n);
    let mut order = vec![0u32; new_n];
    for (old, &r) in remap.iter().enumerate() {
        if r != u32::MAX {
            order[r as usize] = old as u32;
        }
    }
    let acmr_after = analyze_fifo(&new_idx, new_n, 16).acmr;
    let mut attr_map = Map::new();
    for a in &attrs {
        let all01 = a.data.iter().all(|&v| (0.0..=1.0).contains(&v));
        let (ct, norm) = if opts.quantize && a.ct == FLOAT {
            match a.name.as_str() {
                "NORMAL" | "TANGENT" => (BYTE, true),
                n if n.starts_with("TEXCOORD_") && all01 => (UNSIGNED_SHORT, true),
                _ => (FLOAT, false),
            }
        } else {
            (a.ct, a.normalized)
        };
        let (bytes, stride) = encode_attr(a, ct, norm, &order);
        let elem = a.comps * crate::gltf::component_size(ct).unwrap_or(4);
        let view = b.add_view(
            &bytes,
            Some(ARRAY_BUFFER),
            (stride != elem).then_some(stride),
        );
        let mut aj = json!({
            "bufferView": view,
            "componentType": ct,
            "count": new_n,
            "type": type_name(a.comps),
        });
        if norm {
            aj["normalized"] = json!(true);
        }
        if a.name == "POSITION" {
            let mut mn = vec![f32::INFINITY; 3];
            let mut mx = vec![f32::NEG_INFINITY; 3];
            for &o in &order {
                for c in 0..3 {
                    let v = a.data[o as usize * 3 + c];
                    mn[c] = mn[c].min(v);
                    mx[c] = mx[c].max(v);
                }
            }
            aj["min"] = json!(mn);
            aj["max"] = json!(mx);
        }
        attr_map.insert(a.name.clone(), json!(b.push("accessors", aj)));
    }
    let ind = b.add_indices(&new_idx);
    out["attributes"] = Value::Object(attr_map);
    out["indices"] = json!(ind);
    out["mode"] = json!(4);
    Ok(PrimOut {
        json: out,
        welded,
        acmr_before,
        acmr_after,
        tris: new_idx.len() / 3,
    })
}

/// Triangle as (position bit keys, normals), rotated to a canonical start.
type CanonTri = ([[u32; 3]; 3], [[f32; 3]; 3]);

/// Canonical (rotation-normalised) triangle list of position bit patterns.
fn tri_keys(g: &Gltf, mesh: usize) -> Result<Vec<[[u32; 3]; 3]>> {
    let mut out = Vec::new();
    let prims = arr(&arr(&g.json, "meshes")[mesh], "primitives").len();
    for p in 0..prims {
        let t = match g.tri_mesh(mesh, p) {
            Ok(t) => t,
            Err(_) => continue,
        };
        for tri in t.indices.chunks_exact(3) {
            let mut k = [[0u32; 3]; 3];
            for (j, &v) in tri.iter().enumerate() {
                k[j] = t.positions[v as usize].map(|x| if x == 0.0 { 0 } else { x.to_bits() });
            }
            let r = (0..3).min_by_key(|&j| k[j]).unwrap_or(0);
            k.rotate_left(r);
            out.push(k);
        }
    }
    out.sort_unstable();
    Ok(out)
}

pub fn optimize(
    g: &Gltf,
    input_bytes: usize,
    opts: OptimizeOptions,
) -> Result<(Vec<u8>, OptimizeReport)> {
    let mut rep = OptimizeReport {
        before: counts(g, input_bytes),
        quantized: opts.quantize,
        ..Default::default()
    };
    let nodes = arr(&g.json, "nodes");
    let scenes = arr(&g.json, "scenes");
    // ---- node reachability
    let prune_nodes = opts.prune && !scenes.is_empty();
    let mut keep_node = vec![!prune_nodes; nodes.len()];
    let mut stack: Vec<usize> = scenes
        .iter()
        .flat_map(|s| arr(s, "nodes"))
        .filter_map(Value::as_u64)
        .map(|x| x as usize)
        .collect();
    for s in arr(&g.json, "skins") {
        stack.extend(
            arr(s, "joints")
                .iter()
                .filter_map(Value::as_u64)
                .map(|x| x as usize),
        );
        stack.extend(get_usize(s, "skeleton"));
    }
    for a in arr(&g.json, "animations") {
        stack.extend(
            arr(a, "channels")
                .iter()
                .filter_map(|c| c.get("target").and_then(|t| get_usize(t, "node"))),
        );
    }
    while let Some(n) = stack.pop() {
        if n >= nodes.len() || keep_node[n] {
            continue;
        }
        keep_node[n] = true;
        stack.extend(
            arr(&nodes[n], "children")
                .iter()
                .filter_map(Value::as_u64)
                .map(|x| x as usize),
        );
    }
    // ---- meshes / materials / textures
    let meshes = arr(&g.json, "meshes");
    let mut keep_mesh = vec![!opts.prune; meshes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if keep_node[i] {
            if let Some(m) = get_usize(n, "mesh").filter(|&m| m < meshes.len()) {
                keep_mesh[m] = true;
            }
        }
    }
    let materials = arr(&g.json, "materials");
    let mut keep_mat = vec![!opts.prune; materials.len()];
    for (i, m) in meshes.iter().enumerate() {
        if keep_mesh[i] {
            for p in arr(m, "primitives") {
                if let Some(x) = get_usize(p, "material").filter(|&x| x < materials.len()) {
                    keep_mat[x] = true;
                }
            }
        }
    }
    let textures = arr(&g.json, "textures");
    let mut keep_tex = vec![!opts.prune; textures.len()];
    for (i, m) in materials.iter().enumerate() {
        if keep_mat[i] {
            let mut m = m.clone();
            visit_texture_refs(&mut m, &mut |v| {
                if let Some(t) = v
                    .as_u64()
                    .map(|x| x as usize)
                    .filter(|&t| t < keep_tex.len())
                {
                    keep_tex[t] = true;
                }
            });
        }
    }
    let mut keep_img = vec![!opts.prune; g.count("images")];
    let mut keep_smp = vec![!opts.prune; g.count("samplers")];
    for (i, t) in textures.iter().enumerate() {
        if keep_tex[i] {
            if let Some(s) = get_usize(t, "source").filter(|&s| s < keep_img.len()) {
                keep_img[s] = true;
            }
            if let Some(s) = get_usize(t, "sampler").filter(|&s| s < keep_smp.len()) {
                keep_smp[s] = true;
            }
        }
    }
    let node_map = Remap::from_keep(&keep_node);
    let mesh_map = Remap::from_keep(&keep_mesh);
    let tex_map = Remap::from_keep(&keep_tex);
    let img_map = Remap::from_keep(&keep_img);
    let smp_map = Remap::from_keep(&keep_smp);
    let mut b = GltfBuilder::new("gdt-assets3d a3d-gltf-optimize");
    if let Some(a) = g.json.get("asset") {
        let mut a = a.clone();
        a["generator"] = json!("gdt-assets3d a3d-gltf-optimize");
        b.json.insert("asset".into(), a);
    }
    // ---- samplers, images, textures
    for (i, s) in arr(&g.json, "samplers").iter().enumerate() {
        if keep_smp[i] {
            b.push("samplers", s.clone());
        }
    }
    for (i, im) in arr(&g.json, "images").iter().enumerate() {
        if !keep_img[i] {
            continue;
        }
        let mut im = im.clone();
        if let Some(bv) = get_usize(&im, "bufferView") {
            let v = arr(&g.json, "bufferViews")
                .get(bv)
                .ok_or_else(|| A3dError::invalid(format!("images[{i}]: bufferView missing")))?;
            let buf = g
                .buffers
                .get(get_usize(v, "buffer").unwrap_or(usize::MAX))
                .and_then(Option::as_deref)
                .ok_or_else(|| A3dError::invalid(format!("images[{i}]: buffer unavailable")))?;
            let off = get_usize(v, "byteOffset").unwrap_or(0);
            let len = get_usize(v, "byteLength").unwrap_or(0);
            let data = buf
                .get(off..off + len)
                .ok_or_else(|| A3dError::invalid(format!("images[{i}]: out of bounds")))?
                .to_vec();
            im["bufferView"] = json!(b.add_view(&data, None, None));
        }
        b.push("images", im);
    }
    for (i, t) in textures.iter().enumerate() {
        if !keep_tex[i] {
            continue;
        }
        let mut t = t.clone();
        match img_map.get(t.get("source")) {
            Some(s) => t["source"] = json!(s),
            None => {
                if let Some(o) = t.as_object_mut() {
                    o.remove("source");
                }
            }
        }
        match smp_map.get(t.get("sampler")) {
            Some(s) => t["sampler"] = json!(s),
            None => {
                if let Some(o) = t.as_object_mut() {
                    o.remove("sampler");
                }
            }
        }
        b.push("textures", t);
    }
    // ---- materials (with dedup)
    let mut mat_new: Vec<Option<usize>> = vec![None; materials.len()];
    let mut seen: Vec<(String, usize)> = Vec::new();
    for (i, m) in materials.iter().enumerate() {
        if !keep_mat[i] {
            continue;
        }
        let mut m = m.clone();
        visit_texture_refs(&mut m, &mut |v| {
            if let Some(n) = tex_map.get(Some(v)) {
                *v = json!(n);
            }
        });
        let mut key_obj = m.clone();
        if let Some(o) = key_obj.as_object_mut() {
            o.remove("name");
        }
        let key = serde_json::to_string(&key_obj).unwrap_or_default();
        if opts.dedup_materials {
            if let Some((_, idx)) = seen.iter().find(|(k, _)| *k == key) {
                mat_new[i] = Some(*idx);
                rep.materials_merged += 1;
                continue;
            }
        }
        let idx = b.push("materials", m);
        seen.push((key, idx));
        mat_new[i] = Some(idx);
    }
    // ---- meshes
    let (mut ab, mut aa, mut tw) = (0.0, 0.0, 0usize);
    for (mi, m) in meshes.iter().enumerate() {
        if !keep_mesh[mi] {
            continue;
        }
        let mut prims = Vec::new();
        for (pi, p) in arr(m, "primitives").iter().enumerate() {
            let mat = get_usize(p, "material").and_then(|x| mat_new.get(x).copied().flatten());
            let po = process_primitive(g, &mut b, mi, p, pi, mat, opts)?;
            rep.vertices_welded += po.welded;
            ab += po.acmr_before * po.tris as f64;
            aa += po.acmr_after * po.tris as f64;
            tw += po.tris;
            prims.push(po.json);
        }
        let mut nm = m.clone();
        nm["primitives"] = json!(prims);
        b.push("meshes", nm);
    }
    if tw > 0 {
        rep.acmr_before = ab / tw as f64;
        rep.acmr_after = aa / tw as f64;
    }
    // ---- skins, animations (accessors copied verbatim)
    for s in arr(&g.json, "skins") {
        let mut s = s.clone();
        let joints: Vec<usize> = arr(&s, "joints")
            .iter()
            .filter_map(|j| node_map.get(Some(j)))
            .collect();
        s["joints"] = json!(joints);
        if let Some(sk) = s.get("skeleton").cloned() {
            match node_map.get(Some(&sk)) {
                Some(n) => s["skeleton"] = json!(n),
                None => {
                    if let Some(o) = s.as_object_mut() {
                        o.remove("skeleton");
                    }
                }
            }
        }
        if let Some(ib) = get_usize(&s, "inverseBindMatrices") {
            s["inverseBindMatrices"] = json!(copy_accessor(g, &mut b, ib)?);
        }
        b.push("skins", s);
    }
    for a in arr(&g.json, "animations") {
        let mut a = a.clone();
        let mut samplers = Vec::new();
        for s in arr(&a, "samplers") {
            let mut s = s.clone();
            for k in ["input", "output"] {
                if let Some(i) = get_usize(&s, k) {
                    s[k] = json!(copy_accessor(g, &mut b, i)?);
                }
            }
            samplers.push(s);
        }
        let channels: Vec<Value> = arr(&a, "channels")
            .iter()
            .filter_map(|c| {
                let mut c = c.clone();
                let n = node_map.get(c.get("target").and_then(|t| t.get("node")))?;
                c["target"]["node"] = json!(n);
                Some(c)
            })
            .collect();
        a["samplers"] = json!(samplers);
        a["channels"] = json!(channels);
        b.push("animations", a);
    }
    // ---- nodes, scenes
    for (i, n) in nodes.iter().enumerate() {
        if !keep_node[i] {
            continue;
        }
        let mut n = n.clone();
        let children: Vec<usize> = arr(&n, "children")
            .iter()
            .filter_map(|c| node_map.get(Some(c)))
            .collect();
        if let Some(o) = n.as_object_mut() {
            o.remove("children");
            if !children.is_empty() {
                o.insert("children".into(), json!(children));
            }
            if let Some(m) = o.get("mesh").cloned() {
                match mesh_map.get(Some(&m)) {
                    Some(x) => {
                        o.insert("mesh".into(), json!(x));
                    }
                    None => {
                        o.remove("mesh");
                    }
                }
            }
        }
        b.push("nodes", n);
    }
    for s in scenes {
        let mut s = s.clone();
        let roots: Vec<usize> = arr(&s, "nodes")
            .iter()
            .filter_map(|c| node_map.get(Some(c)))
            .collect();
        s["nodes"] = json!(roots);
        b.push("scenes", s);
    }
    // ---- other top-level properties
    if let Some(obj) = g.json.as_object() {
        for (k, v) in obj {
            let handled = [
                "asset",
                "buffers",
                "bufferViews",
                "accessors",
                "samplers",
                "images",
                "textures",
                "materials",
                "meshes",
                "skins",
                "animations",
                "nodes",
                "scenes",
            ];
            if !handled.contains(&k.as_str()) {
                b.json.insert(k.clone(), v.clone());
            }
        }
    }
    if opts.quantize {
        for key in ["extensionsUsed", "extensionsRequired"] {
            let e = b.json.entry(key.to_string()).or_insert_with(|| json!([]));
            if let Some(a) = e.as_array_mut() {
                if !a.iter().any(|x| x == "KHR_mesh_quantization") {
                    a.push(json!("KHR_mesh_quantization"));
                }
            }
        }
    }
    let glb = b.finish();
    // ---- verification
    let out = Gltf::from_bytes(&glb, Path::new("."))?;
    rep.after = counts(&out, glb.len());
    let mut preserved = true;
    let kept: Vec<usize> = (0..meshes.len()).filter(|&i| keep_mesh[i]).collect();
    for (new_i, &old_i) in kept.iter().enumerate() {
        if tri_keys(g, old_i)? != tri_keys(&out, new_i)? {
            preserved = false;
            rep.notes
                .push(format!("mesh {old_i}: triangle set changed"));
        }
        let nprims = arr(&meshes[old_i], "primitives").len();
        for p in 0..nprims {
            let (Ok(a), Ok(bm)) = (g.tri_mesh(old_i, p), out.tri_mesh(new_i, p)) else {
                continue;
            };
            // Pair triangles by canonical position key and compare normals.
            let (Some(na), Some(nb)) = (&a.normals, &bm.normals) else {
                continue;
            };
            let canon = |m: &crate::gltf::TriMesh, n: &[[f32; 3]]| {
                let key = |p: [f32; 3]| p.map(|x| if x == 0.0 { 0 } else { x.to_bits() });
                let mut v: Vec<CanonTri> = m
                    .indices
                    .chunks_exact(3)
                    .map(|t| {
                        let mut k = [0usize, 1, 2].map(|j| key(m.positions[t[j] as usize]));
                        let mut nn = [0usize, 1, 2].map(|j| n[t[j] as usize]);
                        let r = (0..3).min_by_key(|&j| k[j]).unwrap_or(0);
                        k.rotate_left(r);
                        nn.rotate_left(r);
                        (k, nn)
                    })
                    .collect();
                v.sort_by_key(|x| x.0);
                v
            };
            for (x, y) in canon(&a, na).iter().zip(&canon(&bm, nb)) {
                for j in 0..3 {
                    let d = crate::common::dot(
                        crate::common::normalize(x.1[j]),
                        crate::common::normalize(y.1[j]),
                    );
                    let deg = d.clamp(-1.0, 1.0).acos().to_degrees();
                    if deg.is_finite() {
                        rep.max_normal_error_deg = rep.max_normal_error_deg.max(deg);
                    }
                }
            }
        }
    }
    if opts.quantize && rep.max_normal_error_deg > 2.0 {
        preserved = false;
        rep.notes.push(format!(
            "normal quantisation error {:.2}° > 2°",
            rep.max_normal_error_deg
        ));
    }
    rep.geometry_preserved = preserved;
    Ok((glb, rep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::TriMesh;
    use crate::gltf_validate::{validate, Severity};

    /// Unwelded grid (each triangle has its own vertices), shuffled, with
    /// duplicate and unused materials plus an orphan node.
    fn messy() -> Vec<u8> {
        let mut b = GltfBuilder::default();
        let mut t = TriMesh::default();
        let n = 6u32;
        let mut tris = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let p = |x: u32, y: u32| [x as f32, y as f32, 0.0];
                tris.push([p(x, y), p(x + 1, y), p(x, y + 1)]);
                tris.push([p(x + 1, y), p(x + 1, y + 1), p(x, y + 1)]);
            }
        }
        crate::common::Rng::new(5).shuffle(&mut tris);
        for tri in tris {
            for p in tri {
                t.indices.push(t.positions.len() as u32);
                t.positions.push(p);
            }
        }
        t.normals = Some(vec![[0.0, 0.0, 1.0]; t.positions.len()]);
        t.uvs = Some(
            t.positions
                .iter()
                .map(|p| [p[0] / 6.0, p[1] / 6.0])
                .collect(),
        );
        let mat = json!({"pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1]}});
        b.push("materials", mat.clone());
        b.push("materials", mat);
        b.push("materials", json!({"name": "unused"}));
        let p0 = b.add_trimesh(&t, Some(0));
        let p1 = b.add_trimesh(&t, Some(1));
        b.push("meshes", json!({"primitives": [p0, p1]}));
        b.push("nodes", json!({"mesh": 0}));
        b.push("nodes", json!({"name": "orphan"}));
        b.push("scenes", json!({"nodes": [0]}));
        b.finish()
    }

    #[test]
    fn optimizes_and_preserves_geometry() {
        let src = messy();
        let g = Gltf::from_bytes(&src, Path::new(".")).unwrap();
        let (out, rep) = optimize(&g, src.len(), OptimizeOptions::default()).unwrap();
        assert!(rep.geometry_preserved, "{:?}", rep.notes);
        assert_eq!(rep.materials_merged, 1);
        assert_eq!(rep.after.materials, 1);
        assert_eq!(rep.after.nodes, 1);
        assert_eq!(rep.after.vertices, 2 * 49);
        assert!(rep.acmr_after < rep.acmr_before);
        assert!(out.len() < src.len());
        let og = Gltf::from_bytes(&out, Path::new(".")).unwrap();
        let errs: Vec<_> = validate(&og)
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn quantization_is_valid_and_smaller() {
        let src = messy();
        let g = Gltf::from_bytes(&src, Path::new(".")).unwrap();
        let opts = OptimizeOptions {
            quantize: true,
            ..Default::default()
        };
        let (out, rep) = optimize(&g, src.len(), opts).unwrap();
        assert!(rep.geometry_preserved, "{:?}", rep.notes);
        let og = Gltf::from_bytes(&out, Path::new(".")).unwrap();
        assert_eq!(og.json["extensionsRequired"][0], "KHR_mesh_quantization");
        let errs: Vec<_> = validate(&og)
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "{errs:?}");
        let (plain, _) = optimize(&g, src.len(), OptimizeOptions::default()).unwrap();
        assert!(out.len() < plain.len());
    }
}
