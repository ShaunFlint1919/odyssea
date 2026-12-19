//! Minimal glTF 2.0 / GLB document model shared by every mesh tool:
//! parsing (GLB container, data URIs, external buffers), typed accessor
//! reads/writes, triangle extraction, a GLB builder and a GLB writer.

use crate::common::{base64_decode, read_bytes, A3dError, Result, V3};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
pub const CHUNK_JSON: u32 = 0x4E4F_534A;
pub const CHUNK_BIN: u32 = 0x004E_4942;

pub const BYTE: u32 = 5120;
pub const UNSIGNED_BYTE: u32 = 5121;
pub const SHORT: u32 = 5122;
pub const UNSIGNED_SHORT: u32 = 5123;
pub const UNSIGNED_INT: u32 = 5125;
pub const FLOAT: u32 = 5126;
pub const ARRAY_BUFFER: u32 = 34962;
pub const ELEMENT_ARRAY_BUFFER: u32 = 34963;

/// Non-fatal facts about the GLB container, reported by the validator.
#[derive(Clone, Debug, Default)]
pub struct GlbInfo {
    pub version: u32,
    pub declared_len: usize,
    pub actual_len: usize,
    pub issues: Vec<String>,
}

/// A loaded glTF document with resolved buffers.
#[derive(Clone, Debug)]
pub struct Gltf {
    pub json: Value,
    /// Resolved buffer contents (`None` when the URI could not be loaded).
    pub buffers: Vec<Option<Vec<u8>>>,
    pub buffer_errors: Vec<String>,
    pub glb: Option<GlbInfo>,
    pub base_dir: PathBuf,
}

/// Component size in bytes for a glTF componentType.
pub fn component_size(ct: u32) -> Option<usize> {
    match ct {
        BYTE | UNSIGNED_BYTE => Some(1),
        SHORT | UNSIGNED_SHORT => Some(2),
        UNSIGNED_INT | FLOAT => Some(4),
        _ => None,
    }
}

/// Number of components for an accessor type string.
pub fn type_components(t: &str) -> Option<usize> {
    match t {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

pub fn type_name(comps: usize) -> &'static str {
    match comps {
        1 => "SCALAR",
        2 => "VEC2",
        3 => "VEC3",
        4 => "VEC4",
        16 => "MAT4",
        _ => "SCALAR",
    }
}

/// Array under `key` (empty slice when missing or not an array).
pub fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

pub fn get_usize(v: &Value, key: &str) -> Option<usize> {
    v.get(key).and_then(Value::as_u64).map(|x| x as usize)
}

/// Decoded accessor layout.
#[derive(Clone, Debug)]
pub struct AccessorInfo {
    pub buffer_view: Option<usize>,
    pub byte_offset: usize,
    pub component_type: u32,
    pub normalized: bool,
    pub count: usize,
    pub comps: usize,
    pub comp_size: usize,
    pub elem_size: usize,
    pub type_str: String,
}

/// Resolved byte location of an accessor's elements.
#[derive(Clone, Copy, Debug)]
pub struct AccessorLoc {
    pub buffer: usize,
    pub start: usize,
    pub stride: usize,
}

/// Triangle-list view of one mesh primitive.
#[derive(Clone, Debug, Default)]
pub struct TriMesh {
    pub positions: Vec<V3>,
    pub normals: Option<Vec<V3>>,
    pub tangents: Option<Vec<[f32; 4]>>,
    pub uvs: Option<Vec<[f32; 2]>>,
    pub indices: Vec<u32>,
}

impl TriMesh {
    pub fn tri_count(&self) -> usize {
        self.indices.len() / 3
    }
}

#[inline]
fn decode_component(bytes: &[u8], ct: u32, normalized: bool) -> f32 {
    match ct {
        BYTE => {
            let v = bytes[0] as i8 as f32;
            if normalized {
                (v / 127.0).max(-1.0)
            } else {
                v
            }
        }
        UNSIGNED_BYTE => {
            let v = bytes[0] as f32;
            if normalized {
                v / 255.0
            } else {
                v
            }
        }
        SHORT => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]) as f32;
            if normalized {
                (v / 32767.0).max(-1.0)
            } else {
                v
            }
        }
        UNSIGNED_SHORT => {
            let v = u16::from_le_bytes([bytes[0], bytes[1]]) as f32;
            if normalized {
                v / 65535.0
            } else {
                v
            }
        }
        UNSIGNED_INT => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32,
        _ => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

#[inline]
fn decode_uint(bytes: &[u8], ct: u32) -> u32 {
    match ct {
        UNSIGNED_BYTE | BYTE => bytes[0] as u32,
        UNSIGNED_SHORT | SHORT => u16::from_le_bytes([bytes[0], bytes[1]]) as u32,
        _ => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

impl Gltf {
    /// Load a `.gltf` or `.glb` file (detected by magic bytes).
    pub fn load(path: &Path) -> Result<Gltf> {
        let bytes = read_bytes(path)?;
        let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Gltf::from_bytes(&bytes, &base)
    }

    pub fn from_bytes(bytes: &[u8], base_dir: &Path) -> Result<Gltf> {
        let mut glb_bin: Option<Vec<u8>> = None;
        let mut glb_info = None;
        let json: Value = if bytes.len() >= 4 && u32le(bytes, 0) == Some(GLB_MAGIC) {
            let (j, bin, info) = parse_glb(bytes)?;
            glb_bin = bin;
            glb_info = Some(info);
            j
        } else {
            serde_json::from_slice(bytes)
                .map_err(|e| A3dError::parse("glTF JSON", e.to_string()))?
        };
        if !json.is_object() {
            return Err(A3dError::parse("glTF JSON", "root is not an object"));
        }
        let mut buffers = Vec::new();
        let mut buffer_errors = Vec::new();
        for (i, b) in arr(&json, "buffers").iter().enumerate() {
            match b.get("uri").and_then(Value::as_str) {
                None => {
                    if i == 0 && glb_bin.is_some() {
                        buffers.push(glb_bin.take());
                    } else {
                        buffer_errors.push(format!("buffers[{i}]: no uri and no GLB BIN chunk"));
                        buffers.push(None);
                    }
                }
                Some(uri) if uri.starts_with("data:") => match uri.split_once(";base64,") {
                    Some((_, data)) => match base64_decode(data) {
                        Ok(d) => buffers.push(Some(d)),
                        Err(e) => {
                            buffer_errors.push(format!("buffers[{i}]: {e}"));
                            buffers.push(None);
                        }
                    },
                    None => {
                        buffer_errors.push(format!("buffers[{i}]: data URI is not base64"));
                        buffers.push(None);
                    }
                },
                Some(uri) => match read_bytes(&base_dir.join(uri)) {
                    Ok(d) => buffers.push(Some(d)),
                    Err(e) => {
                        buffer_errors.push(format!("buffers[{i}]: {e}"));
                        buffers.push(None);
                    }
                },
            }
        }
        Ok(Gltf {
            json,
            buffers,
            buffer_errors,
            glb: glb_info,
            base_dir: base_dir.to_path_buf(),
        })
    }

    pub fn count(&self, key: &str) -> usize {
        arr(&self.json, key).len()
    }

    /// Parse an accessor's layout (no bounds checks against buffers).
    pub fn accessor(&self, i: usize) -> Result<AccessorInfo> {
        let a = arr(&self.json, "accessors")
            .get(i)
            .ok_or_else(|| A3dError::invalid(format!("accessor {i} does not exist")))?;
        let ct = a
            .get("componentType")
            .and_then(Value::as_u64)
            .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: missing componentType")))?
            as u32;
        let comp_size = component_size(ct)
            .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: bad componentType {ct}")))?;
        let type_str = a
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let comps = type_components(&type_str)
            .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: bad type '{type_str}'")))?;
        let count = get_usize(a, "count")
            .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: missing count")))?;
        Ok(AccessorInfo {
            buffer_view: get_usize(a, "bufferView"),
            byte_offset: get_usize(a, "byteOffset").unwrap_or(0),
            component_type: ct,
            normalized: a
                .get("normalized")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            count,
            comps,
            comp_size,
            elem_size: comps * comp_size,
            type_str,
        })
    }

    /// Resolve and bounds-check where an accessor's data lives.
    pub fn accessor_loc(&self, i: usize, info: &AccessorInfo) -> Result<Option<AccessorLoc>> {
        let Some(bv) = info.buffer_view else {
            return Ok(None);
        };
        let v = arr(&self.json, "bufferViews")
            .get(bv)
            .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: bufferView {bv} missing")))?;
        let buffer = get_usize(v, "buffer").unwrap_or(usize::MAX);
        let data = self
            .buffers
            .get(buffer)
            .and_then(Option::as_ref)
            .ok_or_else(|| A3dError::invalid(format!("bufferViews[{bv}]: buffer unavailable")))?;
        let view_off = get_usize(v, "byteOffset").unwrap_or(0);
        let view_len = get_usize(v, "byteLength").unwrap_or(0);
        let stride = get_usize(v, "byteStride").unwrap_or(info.elem_size);
        let need = if info.count == 0 {
            0
        } else {
            info.byte_offset + stride * (info.count - 1) + info.elem_size
        };
        if need > view_len || view_off + view_len > data.len() {
            return Err(A3dError::invalid(format!(
                "accessors[{i}]: data out of bounds (needs {need} bytes of view {bv} with {view_len})"
            )));
        }
        Ok(Some(AccessorLoc {
            buffer,
            start: view_off + info.byte_offset,
            stride,
        }))
    }

    /// Read an accessor as floats (normalised ints are mapped to [0,1]/[-1,1]).
    /// Returns the flat data and the component count. Sparse is applied.
    pub fn read_f32(&self, i: usize) -> Result<(Vec<f32>, usize)> {
        let info = self.accessor(i)?;
        let mut out = vec![0f32; info.count * info.comps];
        if let Some(loc) = self.accessor_loc(i, &info)? {
            let data = self.buffers[loc.buffer].as_deref().unwrap_or(&[]);
            for e in 0..info.count {
                let base = loc.start + e * loc.stride;
                for c in 0..info.comps {
                    let o = base + c * info.comp_size;
                    out[e * info.comps + c] = decode_component(
                        &data[o..o + info.comp_size],
                        info.component_type,
                        info.normalized,
                    );
                }
            }
        }
        self.apply_sparse(i, &info, &mut out)?;
        Ok((out, info.comps))
    }

    fn apply_sparse(&self, i: usize, info: &AccessorInfo, out: &mut [f32]) -> Result<()> {
        let a = &arr(&self.json, "accessors")[i];
        let Some(sp) = a.get("sparse") else {
            return Ok(());
        };
        let n = get_usize(sp, "count").unwrap_or(0);
        let read_view = |obj: Option<&Value>, elem: usize| -> Result<&[u8]> {
            let obj =
                obj.ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: bad sparse")))?;
            let bv = get_usize(obj, "bufferView").unwrap_or(usize::MAX);
            let v = arr(&self.json, "bufferViews")
                .get(bv)
                .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: sparse view missing")))?;
            let buf = self
                .buffers
                .get(get_usize(v, "buffer").unwrap_or(usize::MAX))
                .and_then(Option::as_deref)
                .ok_or_else(|| A3dError::invalid("sparse buffer unavailable"))?;
            let start =
                get_usize(v, "byteOffset").unwrap_or(0) + get_usize(obj, "byteOffset").unwrap_or(0);
            buf.get(start..start + n * elem)
                .ok_or_else(|| A3dError::invalid(format!("accessors[{i}]: sparse out of bounds")))
        };
        let ict = sp
            .get("indices")
            .and_then(|x| x.get("componentType"))
            .and_then(Value::as_u64)
            .unwrap_or(5125) as u32;
        let isz = component_size(ict).unwrap_or(4);
        let idx = read_view(sp.get("indices"), isz)?;
        let vals = read_view(sp.get("values"), info.elem_size)?;
        for k in 0..n {
            let e = decode_uint(&idx[k * isz..], ict) as usize;
            if e >= info.count {
                return Err(A3dError::invalid(format!(
                    "accessors[{i}]: sparse index {e} out of range"
                )));
            }
            for c in 0..info.comps {
                let o = k * info.elem_size + c * info.comp_size;
                out[e * info.comps + c] = decode_component(
                    &vals[o..o + info.comp_size],
                    info.component_type,
                    info.normalized,
                );
            }
        }
        Ok(())
    }

    /// Read an integer scalar accessor (indices).
    pub fn read_u32(&self, i: usize) -> Result<Vec<u32>> {
        let info = self.accessor(i)?;
        if !matches!(
            info.component_type,
            UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT
        ) {
            return Err(A3dError::invalid(format!(
                "accessors[{i}]: not an unsigned integer accessor"
            )));
        }
        let mut out = vec![0u32; info.count * info.comps];
        if let Some(loc) = self.accessor_loc(i, &info)? {
            let data = self.buffers[loc.buffer].as_deref().unwrap_or(&[]);
            for e in 0..info.count {
                let base = loc.start + e * loc.stride;
                for c in 0..info.comps {
                    out[e * info.comps + c] =
                        decode_uint(&data[base + c * info.comp_size..], info.component_type);
                }
            }
        }
        Ok(out)
    }

    /// Overwrite an index accessor in place (same count, same component type).
    pub fn write_u32(&mut self, i: usize, values: &[u32]) -> Result<()> {
        let info = self.accessor(i)?;
        if values.len() != info.count * info.comps {
            return Err(A3dError::invalid("write_u32: element count mismatch"));
        }
        let loc = self
            .accessor_loc(i, &info)?
            .ok_or_else(|| A3dError::invalid("write_u32: accessor has no bufferView"))?;
        let data = self.buffers[loc.buffer]
            .as_mut()
            .expect("checked by accessor_loc");
        for (e, chunk) in values.chunks(info.comps).enumerate() {
            for (c, &v) in chunk.iter().enumerate() {
                let o = loc.start + e * loc.stride + c * info.comp_size;
                match info.component_type {
                    UNSIGNED_BYTE => data[o] = v as u8,
                    UNSIGNED_SHORT => data[o..o + 2].copy_from_slice(&(v as u16).to_le_bytes()),
                    UNSIGNED_INT => data[o..o + 4].copy_from_slice(&v.to_le_bytes()),
                    _ => return Err(A3dError::invalid("write_u32: not an unsigned accessor")),
                }
            }
        }
        Ok(())
    }

    /// Overwrite a FLOAT accessor in place.
    pub fn write_f32(&mut self, i: usize, values: &[f32]) -> Result<()> {
        let info = self.accessor(i)?;
        if info.component_type != FLOAT || values.len() != info.count * info.comps {
            return Err(A3dError::invalid(
                "write_f32: needs a FLOAT accessor of matching size",
            ));
        }
        let loc = self
            .accessor_loc(i, &info)?
            .ok_or_else(|| A3dError::invalid("write_f32: accessor has no bufferView"))?;
        let data = self.buffers[loc.buffer]
            .as_mut()
            .expect("checked by accessor_loc");
        for (e, chunk) in values.chunks(info.comps).enumerate() {
            for (c, &v) in chunk.iter().enumerate() {
                let o = loc.start + e * loc.stride + c * 4;
                data[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        Ok(())
    }

    fn primitive(&self, mesh: usize, prim: usize) -> Result<&Value> {
        arr(&self.json, "meshes")
            .get(mesh)
            .map(|m| arr(m, "primitives"))
            .and_then(|p| p.get(prim))
            .ok_or_else(|| A3dError::invalid(format!("meshes[{mesh}].primitives[{prim}] missing")))
    }

    /// Accessor index of a named attribute of a primitive.
    pub fn attribute(&self, mesh: usize, prim: usize, name: &str) -> Option<usize> {
        self.primitive(mesh, prim)
            .ok()?
            .get("attributes")?
            .get(name)?
            .as_u64()
            .map(|x| x as usize)
    }

    /// Triangle-list indices of a primitive (strips/fans converted).
    pub fn primitive_indices(
        &self,
        mesh: usize,
        prim: usize,
        vertex_count: usize,
    ) -> Result<Vec<u32>> {
        let p = self.primitive(mesh, prim)?;
        let mode = get_usize(p, "mode").unwrap_or(4);
        let raw: Vec<u32> = match get_usize(p, "indices") {
            Some(a) => self.read_u32(a)?,
            None => (0..vertex_count as u32).collect(),
        };
        Ok(match mode {
            4 => raw[..raw.len() / 3 * 3].to_vec(),
            5 => {
                let mut out = Vec::new();
                for i in 2..raw.len() {
                    if i % 2 == 0 {
                        out.extend_from_slice(&[raw[i - 2], raw[i - 1], raw[i]]);
                    } else {
                        out.extend_from_slice(&[raw[i - 1], raw[i - 2], raw[i]]);
                    }
                }
                out
            }
            6 => {
                let mut out = Vec::new();
                for i in 2..raw.len() {
                    out.extend_from_slice(&[raw[0], raw[i - 1], raw[i]]);
                }
                out
            }
            _ => Vec::new(),
        })
    }

    /// Extract a primitive as an indexed triangle list.
    pub fn tri_mesh(&self, mesh: usize, prim: usize) -> Result<TriMesh> {
        let pos = self.attribute(mesh, prim, "POSITION").ok_or_else(|| {
            A3dError::invalid(format!("meshes[{mesh}].primitives[{prim}]: no POSITION"))
        })?;
        let (p, pc) = self.read_f32(pos)?;
        if pc != 3 {
            return Err(A3dError::invalid("POSITION must be VEC3"));
        }
        let positions: Vec<V3> = p.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
        let n = positions.len();
        let read3 = |name: &str| -> Result<Option<Vec<V3>>> {
            match self.attribute(mesh, prim, name) {
                Some(a) => {
                    let (d, c) = self.read_f32(a)?;
                    if c != 3 || d.len() / 3 != n {
                        return Err(A3dError::invalid(format!("{name}: expected VEC3 x {n}")));
                    }
                    Ok(Some(
                        d.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
                    ))
                }
                None => Ok(None),
            }
        };
        let normals = read3("NORMAL")?;
        let tangents = match self.attribute(mesh, prim, "TANGENT") {
            Some(a) => {
                let (d, c) = self.read_f32(a)?;
                if c != 4 || d.len() / 4 != n {
                    return Err(A3dError::invalid(format!("TANGENT: expected VEC4 x {n}")));
                }
                Some(
                    d.chunks_exact(4)
                        .map(|c| [c[0], c[1], c[2], c[3]])
                        .collect(),
                )
            }
            None => None,
        };
        let uvs = match self.attribute(mesh, prim, "TEXCOORD_0") {
            Some(a) => {
                let (d, c) = self.read_f32(a)?;
                if c != 2 || d.len() / 2 != n {
                    return Err(A3dError::invalid(format!(
                        "TEXCOORD_0: expected VEC2 x {n}"
                    )));
                }
                Some(d.chunks_exact(2).map(|c| [c[0], c[1]]).collect())
            }
            None => None,
        };
        let indices = self.primitive_indices(mesh, prim, n)?;
        if let Some(&bad) = indices.iter().find(|&&i| i as usize >= n) {
            return Err(A3dError::invalid(format!(
                "index {bad} >= vertex count {n}"
            )));
        }
        Ok(TriMesh {
            positions,
            normals,
            tangents,
            uvs,
            indices,
        })
    }

    /// All (mesh, primitive) pairs in document order.
    pub fn primitives(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (m, mesh) in arr(&self.json, "meshes").iter().enumerate() {
            for p in 0..arr(mesh, "primitives").len() {
                out.push((m, p));
            }
        }
        out
    }

    /// Serialise as GLB, merging all buffers into the BIN chunk.
    pub fn to_glb(&self) -> Result<Vec<u8>> {
        let mut json = self.json.clone();
        let mut bin = Vec::new();
        let mut starts = Vec::new();
        for (i, b) in self.buffers.iter().enumerate() {
            let b = b.as_ref().ok_or_else(|| {
                A3dError::invalid(format!("buffers[{i}] unavailable; cannot write GLB"))
            })?;
            while bin.len() % 16 != 0 {
                bin.push(0);
            }
            starts.push(bin.len());
            bin.extend_from_slice(b);
        }
        if let Some(views) = json.get_mut("bufferViews").and_then(Value::as_array_mut) {
            for v in views {
                let b = get_usize(v, "buffer").unwrap_or(0);
                let off =
                    get_usize(v, "byteOffset").unwrap_or(0) + starts.get(b).copied().unwrap_or(0);
                v["buffer"] = json!(0);
                v["byteOffset"] = json!(off);
            }
        }
        if !self.buffers.is_empty() {
            json["buffers"] = json!([{ "byteLength": bin.len() }]);
        }
        Ok(write_glb(&json, &bin))
    }
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn parse_glb(bytes: &[u8]) -> Result<(Value, Option<Vec<u8>>, GlbInfo)> {
    let mut info = GlbInfo {
        version: u32le(bytes, 4).unwrap_or(0),
        declared_len: u32le(bytes, 8).unwrap_or(0) as usize,
        actual_len: bytes.len(),
        issues: Vec::new(),
    };
    if bytes.len() < 20 {
        return Err(A3dError::parse(
            "GLB",
            "file shorter than header + chunk header",
        ));
    }
    if info.version != 2 {
        info.issues
            .push(format!("GLB version {} (expected 2)", info.version));
    }
    if info.declared_len != bytes.len() {
        info.issues.push(format!(
            "GLB header length {} != file size {}",
            info.declared_len,
            bytes.len()
        ));
    }
    let mut off = 12;
    let mut json = None;
    let mut bin = None;
    let mut idx = 0;
    while off + 8 <= bytes.len() {
        let len = u32le(bytes, off).unwrap_or(0) as usize;
        let ty = u32le(bytes, off + 4).unwrap_or(0);
        let start = off + 8;
        if start + len > bytes.len() {
            return Err(A3dError::parse("GLB", format!("chunk {idx} overruns file")));
        }
        if !len.is_multiple_of(4) {
            info.issues
                .push(format!("GLB chunk {idx} length {len} not 4-byte aligned"));
        }
        let data = &bytes[start..start + len];
        match (idx, ty) {
            (0, CHUNK_JSON) => {
                json = Some(
                    serde_json::from_slice::<Value>(data)
                        .map_err(|e| A3dError::parse("GLB JSON chunk", e.to_string()))?,
                )
            }
            (0, _) => return Err(A3dError::parse("GLB", "first chunk is not JSON")),
            (1, CHUNK_BIN) => bin = Some(data.to_vec()),
            (_, CHUNK_BIN) => info.issues.push("extra BIN chunk ignored".into()),
            _ => {}
        }
        off = start + len;
        idx += 1;
    }
    let json = json.ok_or_else(|| A3dError::parse("GLB", "no JSON chunk"))?;
    Ok((json, bin, info))
}

/// Write a GLB container (JSON padded with spaces, BIN with zeros).
pub fn write_glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut js = serde_json::to_vec(json).unwrap_or_default();
    while !js.len().is_multiple_of(4) {
        js.push(b' ');
    }
    let bin_padded = bin.len().div_ceil(4) * 4;
    let has_bin = !bin.is_empty();
    let total = 12 + 8 + js.len() + if has_bin { 8 + bin_padded } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(js.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&js);
    if has_bin {
        out.extend_from_slice(&(bin_padded as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(total, 0);
    }
    out
}

/// Incrementally builds a single-buffer GLB.
pub struct GltfBuilder {
    pub json: Map<String, Value>,
    pub bin: Vec<u8>,
}

impl Default for GltfBuilder {
    fn default() -> Self {
        Self::new("gdt-assets3d")
    }
}

impl GltfBuilder {
    pub fn new(generator: &str) -> Self {
        let mut json = Map::new();
        json.insert(
            "asset".into(),
            json!({"version": "2.0", "generator": generator}),
        );
        GltfBuilder {
            json,
            bin: Vec::new(),
        }
    }

    /// Append `v` to the top-level array `key`, returning its index.
    pub fn push(&mut self, key: &str, v: Value) -> usize {
        let a = self
            .json
            .entry(key.to_string())
            .or_insert_with(|| json!([]));
        let a = a.as_array_mut().expect("top-level arrays only");
        a.push(v);
        a.len() - 1
    }

    pub fn add_view(&mut self, bytes: &[u8], target: Option<u32>, stride: Option<usize>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        if let Some(s) = stride {
            v["byteStride"] = json!(s);
        }
        self.bin.extend_from_slice(bytes);
        self.push("bufferViews", v)
    }

    /// Tightly packed accessor from raw little-endian bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn add_raw_accessor(
        &mut self,
        bytes: &[u8],
        component_type: u32,
        comps: usize,
        count: usize,
        normalized: bool,
        minmax: Option<(Vec<f64>, Vec<f64>)>,
        target: Option<u32>,
    ) -> usize {
        let view = self.add_view(bytes, target, None);
        let mut a = json!({
            "bufferView": view,
            "componentType": component_type,
            "count": count,
            "type": type_name(comps),
        });
        if normalized {
            a["normalized"] = json!(true);
        }
        if let Some((mn, mx)) = minmax {
            a["min"] = json!(mn);
            a["max"] = json!(mx);
        }
        self.push("accessors", a)
    }

    pub fn add_f32(&mut self, data: &[f32], comps: usize, minmax: bool) -> usize {
        let count = data.len() / comps;
        let mm = if minmax && count > 0 {
            let mut mn = vec![f64::INFINITY; comps];
            let mut mx = vec![f64::NEG_INFINITY; comps];
            for e in data.chunks_exact(comps) {
                for c in 0..comps {
                    mn[c] = mn[c].min(e[c] as f64);
                    mx[c] = mx[c].max(e[c] as f64);
                }
            }
            Some((mn, mx))
        } else {
            None
        };
        let mut bytes = Vec::with_capacity(data.len() * 4);
        for v in data {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.add_raw_accessor(&bytes, FLOAT, comps, count, false, mm, Some(ARRAY_BUFFER))
    }

    /// Index accessor, using u16 when every index fits.
    pub fn add_indices(&mut self, idx: &[u32]) -> usize {
        let max = idx.iter().copied().max().unwrap_or(0);
        let (bytes, ct) = if max < 65535 {
            let mut b = Vec::with_capacity(idx.len() * 2);
            for &i in idx {
                b.extend_from_slice(&(i as u16).to_le_bytes());
            }
            (b, UNSIGNED_SHORT)
        } else {
            let mut b = Vec::with_capacity(idx.len() * 4);
            for &i in idx {
                b.extend_from_slice(&i.to_le_bytes());
            }
            (b, UNSIGNED_INT)
        };
        let min = idx.iter().copied().min().unwrap_or(0);
        self.add_raw_accessor(
            &bytes,
            ct,
            1,
            idx.len(),
            false,
            Some((vec![min as f64], vec![max as f64])),
            Some(ELEMENT_ARRAY_BUFFER),
        )
    }

    /// Add a TriMesh as one primitive; returns the primitive JSON.
    pub fn add_trimesh(&mut self, m: &TriMesh, material: Option<usize>) -> Value {
        let flat3 = |v: &[V3]| {
            v.iter()
                .flat_map(|p| p.iter().copied())
                .collect::<Vec<f32>>()
        };
        let mut attrs = Map::new();
        let pos = self.add_f32(&flat3(&m.positions), 3, true);
        attrs.insert("POSITION".into(), json!(pos));
        if let Some(n) = &m.normals {
            let a = self.add_f32(&flat3(n), 3, false);
            attrs.insert("NORMAL".into(), json!(a));
        }
        if let Some(t) = &m.tangents {
            let flat: Vec<f32> = t.iter().flat_map(|p| p.iter().copied()).collect();
            let a = self.add_f32(&flat, 4, false);
            attrs.insert("TANGENT".into(), json!(a));
        }
        if let Some(uv) = &m.uvs {
            let flat: Vec<f32> = uv.iter().flat_map(|p| p.iter().copied()).collect();
            let a = self.add_f32(&flat, 2, false);
            attrs.insert("TEXCOORD_0".into(), json!(a));
        }
        let ind = self.add_indices(&m.indices);
        let mut p = json!({"attributes": attrs, "indices": ind, "mode": 4});
        if let Some(mat) = material {
            p["material"] = json!(mat);
        }
        p
    }

    /// Embed a PNG in the BIN chunk; returns the image index.
    pub fn add_png(&mut self, png: &[u8]) -> usize {
        let view = self.add_view(png, None, None);
        self.push(
            "images",
            json!({"bufferView": view, "mimeType": "image/png"}),
        )
    }

    pub fn finish(mut self) -> Vec<u8> {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        if !self.bin.is_empty() {
            self.json
                .insert("buffers".into(), json!([{"byteLength": self.bin.len()}]));
        }
        write_glb(&Value::Object(self.json), &self.bin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad() -> TriMesh {
        TriMesh {
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            normals: Some(vec![[0.0, 0.0, 1.0]; 4]),
            tangents: None,
            uvs: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn builder_roundtrip() {
        let mut b = GltfBuilder::default();
        let p = b.add_trimesh(&quad(), None);
        b.push("meshes", json!({"primitives": [p]}));
        b.push("nodes", json!({"mesh": 0}));
        b.push("scenes", json!({"nodes": [0]}));
        let glb = b.finish();
        let g = Gltf::from_bytes(&glb, Path::new(".")).unwrap();
        assert!(g.glb.as_ref().unwrap().issues.is_empty());
        let t = g.tri_mesh(0, 0).unwrap();
        assert_eq!(t.positions, quad().positions);
        assert_eq!(t.indices, quad().indices);
        assert_eq!(t.uvs, quad().uvs);
    }

    #[test]
    fn rejects_bad_magic_json() {
        assert!(Gltf::from_bytes(b"not json", Path::new(".")).is_err());
    }

    #[test]
    fn data_uri_and_strip() {
        let mut bytes = Vec::new();
        for v in [
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0,
        ] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let uri = format!(
            "data:application/octet-stream;base64,{}",
            crate::common::base64_encode(&bytes)
        );
        let doc = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"uri": uri, "byteLength": 48}],
            "bufferViews": [{"buffer": 0, "byteLength": 48}],
            "accessors": [{"bufferView": 0, "componentType": FLOAT, "count": 4, "type": "VEC3"}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 5}]}]
        });
        let g = Gltf::from_bytes(&serde_json::to_vec(&doc).unwrap(), Path::new(".")).unwrap();
        let t = g.tri_mesh(0, 0).unwrap();
        assert_eq!(t.indices, vec![0, 1, 2, 2, 1, 3]);
    }
}
