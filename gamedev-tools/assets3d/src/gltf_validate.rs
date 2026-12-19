//! glTF 2.0 / GLB validator: container, schema essentials, buffer /
//! bufferView / accessor bounds and alignment, attribute semantics, index
//! ranges, accessor min/max, node hierarchy (cycles, multiple parents),
//! material / texture / animation / skin references, unused resources.

use crate::gltf::{arr, component_size, get_usize, type_components, Gltf, FLOAT};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub pointer: String,
    pub message: String,
}

#[derive(Default)]
struct Ctx {
    issues: Vec<Issue>,
}

impl Ctx {
    fn err(&mut self, code: &'static str, pointer: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            severity: Severity::Error,
            code,
            pointer: pointer.into(),
            message: message.into(),
        });
    }
    fn warn(&mut self, code: &'static str, pointer: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            severity: Severity::Warning,
            code,
            pointer: pointer.into(),
            message: message.into(),
        });
    }
}

const KNOWN_EXTENSIONS: &[&str] = &[
    "KHR_mesh_quantization",
    "KHR_texture_transform",
    "KHR_materials_unlit",
    "KHR_materials_emissive_strength",
    "KHR_materials_ior",
    "KHR_materials_specular",
    "KHR_materials_transmission",
    "KHR_materials_clearcoat",
    "KHR_materials_volume",
    "KHR_texture_basisu",
    "KHR_lights_punctual",
    "EXT_meshopt_compression",
];

/// Reference tracker for unused-resource detection.
struct Used {
    accessors: Vec<bool>,
    views: Vec<bool>,
    materials: Vec<bool>,
    meshes: Vec<bool>,
    textures: Vec<bool>,
    images: Vec<bool>,
    samplers: Vec<bool>,
    nodes_in_scene: Vec<bool>,
}

fn mark(v: &mut [bool], i: usize) {
    if let Some(x) = v.get_mut(i) {
        *x = true;
    }
}

fn check_ref(
    c: &mut Ctx,
    ptr: String,
    idx: Option<&Value>,
    len: usize,
    what: &str,
) -> Option<usize> {
    let i = idx?.as_u64()? as usize;
    if i >= len {
        c.err(
            "UNRESOLVED_REFERENCE",
            ptr,
            format!("{what} index {i} out of range (have {len})"),
        );
        None
    } else {
        Some(i)
    }
}

fn validate_accessors(g: &Gltf, c: &mut Ctx) {
    let views = arr(&g.json, "bufferViews");
    for (i, a) in arr(&g.json, "accessors").iter().enumerate() {
        let p = format!("/accessors/{i}");
        let ct = get_usize(a, "componentType").unwrap_or(0) as u32;
        let Some(cs) = component_size(ct) else {
            c.err("INVALID_VALUE", &p, format!("componentType {ct} invalid"));
            continue;
        };
        let ty = a.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(comps) = type_components(ty) else {
            c.err("INVALID_VALUE", &p, format!("type '{ty}' invalid"));
            continue;
        };
        let count = get_usize(a, "count").unwrap_or(0);
        if count == 0 {
            c.err("INVALID_VALUE", &p, "count must be >= 1");
        }
        let normalized = a
            .get("normalized")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if normalized && (ct == FLOAT || ct == 5125) {
            c.err(
                "INVALID_VALUE",
                &p,
                "normalized is only allowed for 8/16-bit types",
            );
        }
        let off = get_usize(a, "byteOffset").unwrap_or(0);
        if !off.is_multiple_of(cs) {
            c.err(
                "ACCESSOR_ALIGNMENT",
                &p,
                format!("byteOffset {off} not a multiple of {cs}"),
            );
        }
        let elem = comps * cs;
        if let Some(bv) = check_ref(c, p.clone(), a.get("bufferView"), views.len(), "bufferView") {
            let v = &views[bv];
            let vlen = get_usize(v, "byteLength").unwrap_or(0);
            let voff = get_usize(v, "byteOffset").unwrap_or(0);
            let stride = get_usize(v, "byteStride").unwrap_or(elem);
            if !(voff + off).is_multiple_of(cs) {
                c.err(
                    "ACCESSOR_ALIGNMENT",
                    &p,
                    "total byte offset not aligned to component size",
                );
            }
            if stride < elem {
                c.err(
                    "ACCESSOR_STRIDE",
                    &p,
                    format!("byteStride {stride} < element size {elem}"),
                );
            }
            let need = if count == 0 {
                0
            } else {
                off + stride * (count - 1) + elem
            };
            if need > vlen {
                c.err(
                    "ACCESSOR_OUT_OF_BOUNDS",
                    &p,
                    format!("needs {need} bytes but bufferView {bv} has {vlen}"),
                );
            }
        }
        let has_min = a.get("min").is_some();
        let has_max = a.get("max").is_some();
        if has_min != has_max {
            c.err("ACCESSOR_MIN_MAX", &p, "min and max must both be present");
        }
        for key in ["min", "max"] {
            if let Some(m) = a.get(key).and_then(Value::as_array) {
                if m.len() != comps {
                    c.err(
                        "ACCESSOR_MIN_MAX",
                        &p,
                        format!("{key} has {} values, type needs {comps}", m.len()),
                    );
                }
            }
        }
        // Compare declared bounds with data (only if readable).
        if has_min && has_max && a.get("sparse").is_none() {
            if let Ok((data, n)) = g.read_f32(i) {
                let decl_min = a["min"].as_array().cloned().unwrap_or_default();
                let decl_max = a["max"].as_array().cloned().unwrap_or_default();
                for k in 0..n.min(decl_min.len()).min(decl_max.len()) {
                    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                    for e in data.chunks_exact(n) {
                        lo = lo.min(e[k] as f64);
                        hi = hi.max(e[k] as f64);
                    }
                    let (dmin, dmax) = (
                        decl_min[k].as_f64().unwrap_or(f64::NAN),
                        decl_max[k].as_f64().unwrap_or(f64::NAN),
                    );
                    let tol = 1e-5 * (1.0 + hi.abs().max(lo.abs()));
                    if (dmin - lo).abs() > tol || (dmax - hi).abs() > tol {
                        c.err(
                            "ACCESSOR_MIN_MAX_MISMATCH",
                            &p,
                            format!(
                                "component {k}: declared [{dmin}, {dmax}] but data is [{lo}, {hi}]"
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn validate_buffers(g: &Gltf, c: &mut Ctx) {
    if let Some(info) = &g.glb {
        for m in &info.issues {
            c.err("GLB_CONTAINER", "/", m.clone());
        }
    }
    for e in &g.buffer_errors {
        c.err("BUFFER_UNAVAILABLE", "/buffers", e.clone());
    }
    let buffers = arr(&g.json, "buffers");
    for (i, b) in buffers.iter().enumerate() {
        let p = format!("/buffers/{i}");
        let Some(len) = get_usize(b, "byteLength") else {
            c.err("MISSING_PROPERTY", &p, "byteLength is required");
            continue;
        };
        if let Some(Some(data)) = g.buffers.get(i) {
            if data.len() < len {
                c.err(
                    "BUFFER_TOO_SHORT",
                    &p,
                    format!("byteLength {len} but only {} bytes available", data.len()),
                );
            } else if data.len() > len + 3 {
                c.warn(
                    "BUFFER_PADDING",
                    &p,
                    format!("{} bytes of data beyond byteLength", data.len() - len),
                );
            }
        }
    }
    for (i, v) in arr(&g.json, "bufferViews").iter().enumerate() {
        let p = format!("/bufferViews/{i}");
        let Some(b) = check_ref(c, p.clone(), v.get("buffer"), buffers.len(), "buffer") else {
            if v.get("buffer").is_none() {
                c.err("MISSING_PROPERTY", &p, "buffer is required");
            }
            continue;
        };
        let blen = get_usize(&buffers[b], "byteLength").unwrap_or(0);
        let off = get_usize(v, "byteOffset").unwrap_or(0);
        let len = get_usize(v, "byteLength").unwrap_or(0);
        if len == 0 {
            c.err("INVALID_VALUE", &p, "byteLength must be >= 1");
        }
        if off + len > blen {
            c.err(
                "BUFFER_VIEW_OUT_OF_BOUNDS",
                &p,
                format!("[{off}, +{len}) exceeds buffer {b} length {blen}"),
            );
        }
        if let Some(s) = get_usize(v, "byteStride") {
            if !(4..=252).contains(&s) || s % 4 != 0 {
                c.err(
                    "INVALID_VALUE",
                    &p,
                    format!("byteStride {s} must be 4..252 and a multiple of 4"),
                );
            }
        }
        if let Some(t) = get_usize(v, "target") {
            if t != 34962 && t != 34963 {
                c.err("INVALID_VALUE", &p, format!("target {t} invalid"));
            }
        }
    }
}

fn expected_attr(name: &str) -> Option<(&'static [&'static str], bool)> {
    // (allowed types, float-only)
    if name == "POSITION" || name == "NORMAL" {
        Some((&["VEC3"], true))
    } else if name == "TANGENT" {
        Some((&["VEC4"], true))
    } else if name.starts_with("TEXCOORD_") {
        Some((&["VEC2"], false))
    } else if name.starts_with("COLOR_") {
        Some((&["VEC3", "VEC4"], false))
    } else if name.starts_with("JOINTS_") || name.starts_with("WEIGHTS_") {
        Some((&["VEC4"], false))
    } else {
        None
    }
}

fn validate_meshes(g: &Gltf, c: &mut Ctx, u: &mut Used, quantized: bool) {
    let accessors = arr(&g.json, "accessors");
    let n_mat = g.count("materials");
    for (mi, mesh) in arr(&g.json, "meshes").iter().enumerate() {
        let prims = arr(mesh, "primitives");
        if prims.is_empty() {
            c.err(
                "MISSING_PROPERTY",
                format!("/meshes/{mi}"),
                "primitives must be non-empty",
            );
        }
        for (pi, prim) in prims.iter().enumerate() {
            let p = format!("/meshes/{mi}/primitives/{pi}");
            let mut vcount: Option<usize> = None;
            let Some(attrs) = prim.get("attributes").and_then(Value::as_object) else {
                c.err("MISSING_PROPERTY", &p, "attributes required");
                continue;
            };
            if !attrs.contains_key("POSITION") {
                c.warn(
                    "MESH_NO_POSITION",
                    &p,
                    "primitive has no POSITION attribute",
                );
            }
            for (name, idx) in attrs {
                let ap = format!("{p}/attributes/{name}");
                let Some(ai) = check_ref(c, ap.clone(), Some(idx), accessors.len(), "accessor")
                else {
                    continue;
                };
                mark(&mut u.accessors, ai);
                let a = &accessors[ai];
                let ty = a.get("type").and_then(Value::as_str).unwrap_or("");
                let ct = get_usize(a, "componentType").unwrap_or(0) as u32;
                if let Some((types, float_only)) = expected_attr(name) {
                    if !types.contains(&ty) {
                        c.err(
                            "MESH_ATTRIBUTE_TYPE",
                            &ap,
                            format!("type {ty} not allowed (want {types:?})"),
                        );
                    }
                    if float_only && ct != FLOAT && !quantized {
                        c.err(
                            "MESH_ATTRIBUTE_TYPE",
                            &ap,
                            "must be FLOAT without KHR_mesh_quantization",
                        );
                    }
                }
                if name == "POSITION" && (a.get("min").is_none() || a.get("max").is_none()) {
                    c.err(
                        "MESH_POSITION_BOUNDS",
                        &ap,
                        "POSITION accessor must define min and max",
                    );
                }
                if name == "NORMAL" && ct == FLOAT {
                    if let Ok((d, 3)) = g.read_f32(ai) {
                        let bad = d
                            .chunks_exact(3)
                            .filter(|n| {
                                ((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() - 1.0).abs()
                                    > 5e-3
                            })
                            .count();
                        if bad > 0 {
                            c.err(
                                "MESH_NON_UNIT_NORMAL",
                                &ap,
                                format!("{bad} normals are not unit length"),
                            );
                        }
                    }
                }
                let cnt = get_usize(a, "count").unwrap_or(0);
                match vcount {
                    None => vcount = Some(cnt),
                    Some(v) if v != cnt => {
                        c.err(
                            "MESH_ATTRIBUTE_COUNT",
                            &ap,
                            format!("count {cnt} != other attributes {v}"),
                        );
                    }
                    _ => {}
                }
            }
            for (ti, t) in arr(prim, "targets").iter().enumerate() {
                if let Some(obj) = t.as_object() {
                    for idx in obj.values() {
                        if let Some(ai) = check_ref(
                            c,
                            format!("{p}/targets/{ti}"),
                            Some(idx),
                            accessors.len(),
                            "accessor",
                        ) {
                            mark(&mut u.accessors, ai);
                        }
                    }
                }
            }
            let mode = get_usize(prim, "mode").unwrap_or(4);
            if mode > 6 {
                c.err("INVALID_VALUE", &p, format!("mode {mode} invalid"));
            }
            if let Some(m) = check_ref(
                c,
                format!("{p}/material"),
                prim.get("material"),
                n_mat,
                "material",
            ) {
                mark(&mut u.materials, m);
            }
            let count = if let Some(ii) = check_ref(
                c,
                format!("{p}/indices"),
                prim.get("indices"),
                accessors.len(),
                "accessor",
            ) {
                mark(&mut u.accessors, ii);
                let a = &accessors[ii];
                let ct = get_usize(a, "componentType").unwrap_or(0);
                if !matches!(ct, 5121 | 5123 | 5125)
                    || a.get("type").and_then(Value::as_str) != Some("SCALAR")
                {
                    c.err(
                        "MESH_INDICES_TYPE",
                        format!("{p}/indices"),
                        "indices must be unsigned SCALAR",
                    );
                }
                if let Some(bv) = get_usize(a, "bufferView") {
                    if arr(&g.json, "bufferViews")
                        .get(bv)
                        .and_then(|v| v.get("byteStride"))
                        .is_some()
                    {
                        c.err(
                            "MESH_INDICES_STRIDE",
                            format!("{p}/indices"),
                            "index bufferView must not set byteStride",
                        );
                    }
                }
                if let (Some(vc), Ok(idx)) = (vcount, g.read_u32(ii)) {
                    let bad = idx.iter().filter(|&&i| i as usize >= vc).count();
                    if bad > 0 {
                        let max = idx.iter().max().copied().unwrap_or(0);
                        c.err(
                            "MESH_INDEX_OUT_OF_RANGE",
                            format!("{p}/indices"),
                            format!("{bad} indices >= vertex count {vc} (max {max})"),
                        );
                    }
                    let restart = match ct {
                        5121 => 255,
                        5123 => 65535,
                        _ => u32::MAX,
                    };
                    if idx.contains(&restart) {
                        c.err(
                            "MESH_INDEX_RESTART",
                            format!("{p}/indices"),
                            "primitive-restart value used as index",
                        );
                    }
                    if mode == 4 {
                        let degenerate = idx
                            .chunks_exact(3)
                            .filter(|t| t[0] == t[1] || t[1] == t[2] || t[0] == t[2])
                            .count();
                        if degenerate > 0 {
                            c.warn(
                                "MESH_DEGENERATE_TRIANGLES",
                                format!("{p}/indices"),
                                format!("{degenerate} degenerate triangles"),
                            );
                        }
                    }
                }
                get_usize(a, "count").unwrap_or(0)
            } else {
                vcount.unwrap_or(0)
            };
            if mode == 4 && count % 3 != 0 {
                c.err(
                    "MESH_INVALID_COUNT",
                    &p,
                    format!("triangle list with {count} vertices/indices"),
                );
            }
        }
    }
}

fn validate_nodes(g: &Gltf, c: &mut Ctx, u: &mut Used) {
    let nodes = arr(&g.json, "nodes");
    let n = nodes.len();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for (i, node) in nodes.iter().enumerate() {
        let p = format!("/nodes/{i}");
        for ch in arr(node, "children") {
            if let Some(cidx) = check_ref(c, format!("{p}/children"), Some(ch), n, "node") {
                if cidx == i {
                    c.err("NODE_LOOP", &p, "node is its own child");
                } else if let Some(prev) = parent[cidx] {
                    c.err(
                        "NODE_MULTIPLE_PARENTS",
                        format!("/nodes/{cidx}"),
                        format!("has parents {prev} and {i}"),
                    );
                } else {
                    parent[cidx] = Some(i);
                }
            }
        }
        if let Some(m) = check_ref(
            c,
            format!("{p}/mesh"),
            node.get("mesh"),
            g.count("meshes"),
            "mesh",
        ) {
            mark(&mut u.meshes, m);
        }
        check_ref(
            c,
            format!("{p}/skin"),
            node.get("skin"),
            g.count("skins"),
            "skin",
        );
        check_ref(
            c,
            format!("{p}/camera"),
            node.get("camera"),
            g.count("cameras"),
            "camera",
        );
        if node.get("matrix").is_some()
            && (node.get("translation").is_some()
                || node.get("rotation").is_some()
                || node.get("scale").is_some())
        {
            c.err(
                "NODE_MATRIX_TRS",
                &p,
                "matrix and TRS are mutually exclusive",
            );
        }
        if let Some(r) = node.get("rotation").and_then(Value::as_array) {
            let l: f64 = r
                .iter()
                .filter_map(Value::as_f64)
                .map(|x| x * x)
                .sum::<f64>()
                .sqrt();
            if r.len() != 4 || (l - 1.0).abs() > 1e-3 {
                c.err(
                    "NODE_ROTATION_NON_UNIT",
                    &p,
                    format!("rotation quaternion length {l:.4}"),
                );
            }
        }
    }
    // Cycle detection by walking parent chains.
    for start in 0..n {
        let mut steps = 0;
        let mut cur = parent[start];
        while let Some(p) = cur {
            if p == start || steps > n {
                c.err(
                    "NODE_LOOP",
                    format!("/nodes/{start}"),
                    "node hierarchy contains a cycle",
                );
                break;
            }
            cur = parent[p];
            steps += 1;
        }
    }
    let scenes = arr(&g.json, "scenes");
    check_ref(
        c,
        "/scene".into(),
        g.json.get("scene"),
        scenes.len(),
        "scene",
    );
    for (si, s) in scenes.iter().enumerate() {
        for r in arr(s, "nodes") {
            if let Some(ri) = check_ref(c, format!("/scenes/{si}/nodes"), Some(r), n, "node") {
                if parent[ri].is_some() {
                    c.err(
                        "SCENE_NON_ROOT_NODE",
                        format!("/scenes/{si}"),
                        format!("node {ri} is not a root"),
                    );
                }
                // Mark the subtree.
                let mut stack = vec![ri];
                let mut guard = 0;
                while let Some(x) = stack.pop() {
                    guard += 1;
                    if guard > n * 2 || u.nodes_in_scene[x] {
                        continue;
                    }
                    u.nodes_in_scene[x] = true;
                    for ch in arr(&nodes[x], "children") {
                        if let Some(ci) = ch.as_u64().map(|v| v as usize).filter(|&v| v < n) {
                            stack.push(ci);
                        }
                    }
                }
            }
        }
    }
}

fn texture_refs(v: &Value, out: &mut Vec<(String, Value)>, path: &str) {
    if let Some(obj) = v.as_object() {
        for (k, x) in obj {
            let p = format!("{path}/{k}");
            if k.ends_with("Texture") {
                if let Some(i) = x.get("index") {
                    out.push((p.clone(), i.clone()));
                }
            }
            texture_refs(x, out, &p);
        }
    }
}

fn validate_materials(g: &Gltf, c: &mut Ctx, u: &mut Used) {
    let n_tex = g.count("textures");
    for (mi, m) in arr(&g.json, "materials").iter().enumerate() {
        let mut refs = Vec::new();
        texture_refs(m, &mut refs, &format!("/materials/{mi}"));
        for (p, idx) in refs {
            if let Some(t) = check_ref(c, p, Some(&idx), n_tex, "texture") {
                mark(&mut u.textures, t);
            }
        }
        if let Some(f) = m
            .get("pbrMetallicRoughness")
            .and_then(|p| p.get("baseColorFactor"))
            .and_then(Value::as_array)
        {
            if f.len() != 4
                || f.iter()
                    .any(|x| !(0.0..=1.0).contains(&x.as_f64().unwrap_or(-1.0)))
            {
                c.err(
                    "INVALID_VALUE",
                    format!("/materials/{mi}"),
                    "baseColorFactor must be 4 values in [0,1]",
                );
            }
        }
    }
    let n_img = g.count("images");
    let n_samp = g.count("samplers");
    for (ti, t) in arr(&g.json, "textures").iter().enumerate() {
        if let Some(i) = check_ref(
            c,
            format!("/textures/{ti}/source"),
            t.get("source"),
            n_img,
            "image",
        ) {
            mark(&mut u.images, i);
        }
        if let Some(s) = check_ref(
            c,
            format!("/textures/{ti}/sampler"),
            t.get("sampler"),
            n_samp,
            "sampler",
        ) {
            mark(&mut u.samplers, s);
        }
    }
    let n_views = g.count("bufferViews");
    for (ii, im) in arr(&g.json, "images").iter().enumerate() {
        let p = format!("/images/{ii}");
        match (im.get("uri"), im.get("bufferView")) {
            (Some(_), Some(_)) => {
                c.err("IMAGE_URI_AND_VIEW", &p, "uri and bufferView are exclusive")
            }
            (None, Some(bv)) => {
                if let Some(v) = check_ref(c, p.clone(), Some(bv), n_views, "bufferView") {
                    mark(&mut u.views, v);
                }
                if im.get("mimeType").is_none() {
                    c.err("MISSING_PROPERTY", &p, "mimeType required with bufferView");
                }
            }
            (None, None) => c.err("MISSING_PROPERTY", &p, "image needs uri or bufferView"),
            _ => {}
        }
    }
}

fn validate_anim_skins(g: &Gltf, c: &mut Ctx, u: &mut Used) {
    let n_acc = g.count("accessors");
    let n_nodes = g.count("nodes");
    for (ai, anim) in arr(&g.json, "animations").iter().enumerate() {
        let samplers = arr(anim, "samplers");
        for (si, s) in samplers.iter().enumerate() {
            let p = format!("/animations/{ai}/samplers/{si}");
            if let Some(inp) = check_ref(c, format!("{p}/input"), s.get("input"), n_acc, "accessor")
            {
                mark(&mut u.accessors, inp);
                let a = &arr(&g.json, "accessors")[inp];
                if a.get("min").is_none() || a.get("max").is_none() {
                    c.err(
                        "ANIMATION_INPUT_BOUNDS",
                        &p,
                        "input accessor must define min/max",
                    );
                }
                if let Ok((times, 1)) = g.read_f32(inp) {
                    if times.windows(2).any(|w| w[1] <= w[0]) {
                        c.err(
                            "ANIMATION_INPUT_ORDER",
                            &p,
                            "keyframe times must be strictly increasing",
                        );
                    }
                }
            }
            if let Some(o) = check_ref(c, format!("{p}/output"), s.get("output"), n_acc, "accessor")
            {
                mark(&mut u.accessors, o);
            }
        }
        for (ci, ch) in arr(anim, "channels").iter().enumerate() {
            let p = format!("/animations/{ai}/channels/{ci}");
            check_ref(
                c,
                format!("{p}/sampler"),
                ch.get("sampler"),
                samplers.len(),
                "sampler",
            );
            if let Some(t) = ch.get("target") {
                check_ref(
                    c,
                    format!("{p}/target/node"),
                    t.get("node"),
                    n_nodes,
                    "node",
                );
                let path = t.get("path").and_then(Value::as_str).unwrap_or("");
                if !matches!(path, "translation" | "rotation" | "scale" | "weights") {
                    c.err("INVALID_VALUE", &p, format!("target.path '{path}' invalid"));
                }
            }
        }
    }
    for (si, s) in arr(&g.json, "skins").iter().enumerate() {
        let p = format!("/skins/{si}");
        let joints = arr(s, "joints");
        if joints.is_empty() {
            c.err("MISSING_PROPERTY", &p, "joints must be non-empty");
        }
        for j in joints {
            check_ref(c, format!("{p}/joints"), Some(j), n_nodes, "node");
        }
        if let Some(ib) = check_ref(
            c,
            format!("{p}/inverseBindMatrices"),
            s.get("inverseBindMatrices"),
            n_acc,
            "accessor",
        ) {
            mark(&mut u.accessors, ib);
            let a = &arr(&g.json, "accessors")[ib];
            if get_usize(a, "count").unwrap_or(0) < joints.len() {
                c.err("SKIN_IBM_COUNT", &p, "inverseBindMatrices count < joints");
            }
        }
    }
}

/// Validate a loaded document; returns issues sorted by severity.
pub fn validate(g: &Gltf) -> Vec<Issue> {
    let mut c = Ctx::default();
    let ver = g
        .json
        .get("asset")
        .and_then(|a| a.get("version"))
        .and_then(Value::as_str);
    match ver {
        Some("2.0") => {}
        Some(v) => c.err(
            "UNSUPPORTED_VERSION",
            "/asset/version",
            format!("version '{v}' (want 2.0)"),
        ),
        None => c.err("MISSING_PROPERTY", "/asset", "asset.version is required"),
    }
    let used_ext: Vec<&str> = arr(&g.json, "extensionsUsed")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for e in arr(&g.json, "extensionsRequired")
        .iter()
        .filter_map(Value::as_str)
    {
        if !used_ext.contains(&e) {
            c.err(
                "EXTENSION_REQUIRED_NOT_USED",
                "/extensionsRequired",
                format!("{e} not in extensionsUsed"),
            );
        }
        if !KNOWN_EXTENSIONS.contains(&e) {
            c.err(
                "UNSUPPORTED_EXTENSION",
                "/extensionsRequired",
                format!("required extension {e} is unknown"),
            );
        }
    }
    let quantized = used_ext.contains(&"KHR_mesh_quantization");
    let mut u = Used {
        accessors: vec![false; g.count("accessors")],
        views: vec![false; g.count("bufferViews")],
        materials: vec![false; g.count("materials")],
        meshes: vec![false; g.count("meshes")],
        textures: vec![false; g.count("textures")],
        images: vec![false; g.count("images")],
        samplers: vec![false; g.count("samplers")],
        nodes_in_scene: vec![false; g.count("nodes")],
    };
    validate_buffers(g, &mut c);
    validate_accessors(g, &mut c);
    validate_meshes(g, &mut c, &mut u, quantized);
    validate_nodes(g, &mut c, &mut u);
    validate_materials(g, &mut c, &mut u);
    validate_anim_skins(g, &mut c, &mut u);
    for (i, a) in arr(&g.json, "accessors").iter().enumerate() {
        if u.accessors[i] {
            if let Some(bv) = get_usize(a, "bufferView") {
                mark(&mut u.views, bv);
            }
            if let Some(sp) = a.get("sparse") {
                for k in ["indices", "values"] {
                    if let Some(bv) = sp.get(k).and_then(|x| get_usize(x, "bufferView")) {
                        mark(&mut u.views, bv);
                    }
                }
            }
        }
    }
    for (name, v) in [
        ("accessors", &u.accessors),
        ("bufferViews", &u.views),
        ("materials", &u.materials),
        ("meshes", &u.meshes),
        ("textures", &u.textures),
        ("images", &u.images),
        ("samplers", &u.samplers),
    ] {
        for (i, used) in v.iter().enumerate() {
            if !used {
                c.warn("UNUSED_OBJECT", format!("/{name}/{i}"), "not referenced");
            }
        }
    }
    if g.count("scenes") > 0 {
        for (i, used) in u.nodes_in_scene.iter().enumerate() {
            if !used {
                c.warn(
                    "NODE_NOT_IN_SCENE",
                    format!("/nodes/{i}"),
                    "not reachable from any scene",
                );
            }
        }
    }
    c.issues.sort_by_key(|i| i.severity);
    c.issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::{GltfBuilder, TriMesh};
    use serde_json::json;
    use std::path::Path;

    fn valid_glb() -> Vec<u8> {
        let mut b = GltfBuilder::default();
        let m = TriMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: Some(vec![[0.0, 0.0, 1.0]; 3]),
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        b.push(
            "materials",
            json!({"pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1]}}),
        );
        let p = b.add_trimesh(&m, Some(0));
        b.push("meshes", json!({"primitives": [p]}));
        b.push("nodes", json!({"mesh": 0}));
        b.push("scenes", json!({"nodes": [0]}));
        b.json.insert("scene".into(), json!(0));
        b.finish()
    }

    #[test]
    fn clean_file_has_no_issues() {
        let g = Gltf::from_bytes(&valid_glb(), Path::new(".")).unwrap();
        let issues = validate(&g);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn detects_broken_references_and_cycles() {
        let mut g = Gltf::from_bytes(&valid_glb(), Path::new(".")).unwrap();
        g.json["nodes"] = json!([{"mesh": 0, "children": [1]}, {"children": [0]}, {"mesh": 9}]);
        g.json["meshes"][0]["primitives"][0]["material"] = json!(5);
        g.json["accessors"][0]["count"] = json!(1000);
        let codes: Vec<&str> = validate(&g).iter().map(|i| i.code).collect();
        for want in [
            "NODE_LOOP",
            "UNRESOLVED_REFERENCE",
            "ACCESSOR_OUT_OF_BOUNDS",
            "MESH_ATTRIBUTE_COUNT",
        ] {
            assert!(codes.contains(&want), "missing {want} in {codes:?}");
        }
    }

    #[test]
    fn detects_index_out_of_range() {
        let mut g = Gltf::from_bytes(&valid_glb(), Path::new(".")).unwrap();
        let ia = g.json["meshes"][0]["primitives"][0]["indices"]
            .as_u64()
            .unwrap() as usize;
        g.write_u32(ia, &[0, 1, 7]).unwrap();
        let codes: Vec<&str> = validate(&g).iter().map(|i| i.code).collect();
        assert!(codes.contains(&"MESH_INDEX_OUT_OF_RANGE"), "{codes:?}");
    }
}
