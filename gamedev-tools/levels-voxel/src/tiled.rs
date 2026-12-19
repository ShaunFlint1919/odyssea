//! `lvx-tiled`: Tiled JSON (TMJ) map reader, validator and normalized exporter.
//!
//! Supports tile layers with CSV (plain JSON array) or base64 data (uncompressed, zlib or
//! gzip), infinite maps (chunks), group layers (flattened), object layers (rect, point,
//! ellipse, polygon, polyline, tile objects) and tilesets with `firstgid` (embedded or
//! external). Global tile ids keep Tiled's flip flags in the top bits.
//!
//! Normalized cell encoding (`u32`): `0` = empty, else bits 0..=19 = local tile id + 1,
//! bits 20..=22 = flip flags (1 = horizontal, 2 = vertical, 4 = anti-diagonal), bit 23 =
//! hexagonal 120° rotation, bits 24..=31 = tileset index (in `firstgid` order).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::common::{base64_decode, error_count, inflate, Issue, LvxError, Result};
use crate::convert::{Entity, Layer, Level};

pub const FLIP_H: u32 = 0x8000_0000;
pub const FLIP_V: u32 = 0x4000_0000;
pub const FLIP_D: u32 = 0x2000_0000;
pub const ROT_HEX: u32 = 0x1000_0000;
pub const GID_MASK: u32 = 0x0FFF_FFFF;

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct TmjMap {
    #[serde(default)]
    pub orientation: String,
    pub width: u32,
    pub height: u32,
    pub tilewidth: u32,
    pub tileheight: u32,
    #[serde(default)]
    pub infinite: bool,
    #[serde(default)]
    pub layers: Vec<TmjLayer>,
    #[serde(default)]
    pub tilesets: Vec<TmjTileset>,
    #[serde(default)]
    pub properties: Vec<TmjProperty>,
}

#[derive(Debug, Deserialize)]
pub struct TmjLayer {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub x: i64,
    #[serde(default)]
    pub y: i64,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    #[serde(default)]
    pub chunks: Option<Vec<TmjChunk>>,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default)]
    pub compression: Option<String>,
    #[serde(default)]
    pub objects: Vec<TmjObject>,
    #[serde(default)]
    pub layers: Vec<TmjLayer>,
    #[serde(default = "yes")]
    pub visible: bool,
}

#[derive(Debug, Deserialize)]
pub struct TmjChunk {
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Deserialize)]
pub struct TmjObject {
    #[serde(default)]
    pub id: u32,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(default)]
    pub rotation: f64,
    #[serde(default)]
    pub gid: Option<u32>,
    #[serde(default)]
    pub point: bool,
    #[serde(default)]
    pub ellipse: bool,
    #[serde(default)]
    pub polygon: Option<Vec<Pt>>,
    #[serde(default)]
    pub polyline: Option<Vec<Pt>>,
    #[serde(default)]
    pub properties: Vec<TmjProperty>,
}

#[derive(Debug, Deserialize)]
pub struct TmjProperty {
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub propertytype: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct TmjTileset {
    pub firstgid: u32,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tilecount: Option<u32>,
}

/// Parse TMJ text.
pub fn parse(text: &str) -> Result<TmjMap> {
    crate::common::parse_json(text)
}

/// Decode a layer/chunk `data` field into raw global tile ids.
pub fn decode_data(
    data: &serde_json::Value,
    encoding: Option<&str>,
    compression: Option<&str>,
) -> Result<Vec<u32>> {
    match data {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|v| {
                v.as_u64()
                    .filter(|&n| n <= u32::MAX as u64)
                    .map(|n| n as u32)
                    .ok_or_else(|| LvxError::Parse(format!("bad tile id {v} in CSV data")))
            })
            .collect(),
        serde_json::Value::String(s) => {
            if encoding.unwrap_or("csv") != "base64" {
                return Err(LvxError::Parse(
                    "string data requires encoding=base64".into(),
                ));
            }
            let raw = base64_decode(s)?;
            let bytes = match compression.unwrap_or("") {
                "" => raw,
                "zlib" => inflate(&raw, false)?,
                "gzip" => inflate(&raw, true)?,
                other => {
                    return Err(LvxError::Parse(format!(
                        "unsupported compression {other:?}"
                    )))
                }
            };
            if bytes.len() % 4 != 0 {
                return Err(LvxError::Parse(format!(
                    "decoded tile data is {} bytes, not a multiple of 4",
                    bytes.len()
                )));
            }
            Ok(bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect())
        }
        _ => Err(LvxError::Parse(
            "layer data must be an array or a string".into(),
        )),
    }
}

#[derive(Debug, Serialize)]
pub struct ExTileset {
    pub name: String,
    pub first_gid: u32,
    pub tile_count: Option<u32>,
    pub external: bool,
}

#[derive(Debug, Serialize)]
pub struct ExObject {
    pub id: u32,
    pub name: String,
    pub class: String,
    pub shape: &'static str,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub rotation: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<Pt>,
    pub props: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct ExLayer {
    pub name: String,
    pub kind: &'static str,
    pub visible: bool,
    pub origin: [i64; 2],
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ExObject>,
}

#[derive(Debug, Serialize)]
pub struct Export {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tilesets: Vec<ExTileset>,
    pub layers: Vec<ExLayer>,
}

#[derive(Debug, Default, Serialize)]
pub struct Stats {
    pub tile_layers: usize,
    pub object_layers: usize,
    pub filled_cells: usize,
    pub flipped_cells: usize,
    pub objects: usize,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub ok: bool,
    pub errors: usize,
    pub stats: Stats,
    pub issues: Vec<Issue>,
    #[serde(skip)]
    pub export: Export,
}

/// Gid resolver over tilesets sorted by `firstgid`.
struct Resolver<'a> {
    sets: Vec<(usize, &'a TmjTileset)>,
}

impl Resolver<'_> {
    /// `Ok(Some(packed))` for a valid gid, `Ok(None)` for empty, `Err(msg)` for invalid.
    fn pack(&self, raw: u32) -> std::result::Result<u32, String> {
        let gid = raw & GID_MASK;
        if gid == 0 {
            return Ok(0);
        }
        let pos = self.sets.partition_point(|(_, t)| t.firstgid <= gid);
        if pos == 0 {
            return Err(format!("gid {gid} is below every tileset firstgid"));
        }
        let (si, ts) = self.sets[pos - 1];
        let local = gid - ts.firstgid;
        if let Some(n) = ts.tilecount {
            if local >= n {
                return Err(format!(
                    "gid {gid} is past the end of tileset {:?} (firstgid {}, {n} tiles)",
                    ts.name, ts.firstgid
                ));
            }
        }
        if local >= 0xF_FFFF {
            return Err(format!("local tile id {local} too large to export"));
        }
        let flags = (raw & FLIP_H != 0) as u32
            | ((raw & FLIP_V != 0) as u32) << 1
            | ((raw & FLIP_D != 0) as u32) << 2
            | ((raw & ROT_HEX != 0) as u32) << 3;
        Ok((si as u32) << 24 | flags << 20 | (local + 1))
    }
}

/// Property list → map. String properties tagged `propertytype: "lvx-json"` (written by
/// `lvx-convert` for non-scalar values) are decoded back to JSON.
fn props_map(props: &[TmjProperty]) -> BTreeMap<String, serde_json::Value> {
    props
        .iter()
        .map(|p| {
            let v = match (&p.value, p.propertytype.as_str()) {
                (serde_json::Value::String(s), "lvx-json") => {
                    serde_json::from_str(s).unwrap_or_else(|_| p.value.clone())
                }
                _ => p.value.clone(),
            };
            (p.name.clone(), v)
        })
        .collect()
}

/// Validate a map and build the normalized export.
pub fn analyze(map: &TmjMap) -> Analysis {
    let mut issues = Vec::new();
    let mut stats = Stats::default();
    if map.width == 0 || map.height == 0 || map.tilewidth == 0 || map.tileheight == 0 {
        issues.push(Issue::error(
            "map-size",
            "map and tile sizes must be positive",
        ));
    }
    if !matches!(map.orientation.as_str(), "orthogonal" | "") {
        issues.push(Issue::warning(
            "orientation",
            format!(
                "orientation {:?}: coordinates exported unprojected",
                map.orientation
            ),
        ));
    }
    let mut order: Vec<usize> = (0..map.tilesets.len()).collect();
    order.sort_by_key(|&i| map.tilesets[i].firstgid);
    let mut tilesets = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        let t = &map.tilesets[i];
        if t.firstgid == 0 {
            issues.push(Issue::error(
                "tileset-firstgid",
                format!("tileset {:?} has firstgid 0", t.name),
            ));
        }
        if t.source.is_some() && t.tilecount.is_none() {
            issues.push(Issue::warning(
                "tileset-external",
                format!(
                    "external tileset {:?}: tile count unknown, gids above firstgid {} unchecked",
                    t.source.as_deref().unwrap_or(""),
                    t.firstgid
                ),
            ));
        }
        if let (Some(n), Some(&next)) = (t.tilecount, order.get(k + 1)) {
            let nf = map.tilesets[next].firstgid;
            if t.firstgid + n > nf {
                issues.push(Issue::error(
                    "tileset-overlap",
                    format!("tileset {:?} gid range overlaps firstgid {nf}", t.name),
                ));
            }
        }
        tilesets.push(ExTileset {
            name: if t.name.is_empty() {
                t.source.clone().unwrap_or_default()
            } else {
                t.name.clone()
            },
            first_gid: t.firstgid,
            tile_count: t.tilecount,
            external: t.source.is_some(),
        });
    }
    let resolver = Resolver {
        sets: order
            .iter()
            .enumerate()
            .map(|(k, &i)| (k, &map.tilesets[i]))
            .collect(),
    };
    let mut layers = Vec::new();
    let mut object_ids = HashSet::new();
    let mut stack: Vec<(String, &TmjLayer)> = map
        .layers
        .iter()
        .rev()
        .map(|l| (l.name.clone(), l))
        .collect();
    while let Some((path, layer)) = stack.pop() {
        match layer.kind.as_str() {
            "group" => {
                for child in layer.layers.iter().rev() {
                    stack.push((format!("{path}/{}", child.name), child));
                }
            }
            "tilelayer" => {
                stats.tile_layers += 1;
                if let Some(l) = tile_layer(map, layer, &path, &resolver, &mut issues, &mut stats) {
                    layers.push(l);
                }
            }
            "objectgroup" => {
                stats.object_layers += 1;
                let mut objects = Vec::new();
                for o in &layer.objects {
                    stats.objects += 1;
                    if !object_ids.insert(o.id) {
                        issues.push(Issue::error(
                            "object-id-dup",
                            format!("duplicate object id {} in {path:?}", o.id),
                        ));
                    }
                    let pw = (map.width * map.tilewidth) as f64;
                    let ph = (map.height * map.tileheight) as f64;
                    if !map.infinite && (o.x < 0.0 || o.y < 0.0 || o.x > pw || o.y > ph) {
                        issues.push(Issue::warning(
                            "object-bounds",
                            format!(
                                "object {} ({:?}) at ({}, {}) lies outside the map",
                                o.id, o.name, o.x, o.y
                            ),
                        ));
                    }
                    let mut tile = None;
                    let (shape, points) = if let Some(p) = &o.polygon {
                        if p.len() < 3 {
                            issues.push(Issue::error(
                                "polygon-degenerate",
                                format!("object {} polygon has {} points", o.id, p.len()),
                            ));
                        }
                        ("polygon", p.clone())
                    } else if let Some(p) = &o.polyline {
                        if p.len() < 2 {
                            issues.push(Issue::error(
                                "polyline-degenerate",
                                format!("object {} polyline has {} points", o.id, p.len()),
                            ));
                        }
                        ("polyline", p.clone())
                    } else if o.point {
                        ("point", Vec::new())
                    } else if o.ellipse {
                        ("ellipse", Vec::new())
                    } else if let Some(g) = o.gid {
                        match resolver.pack(g) {
                            Ok(p) => tile = Some(p),
                            Err(m) => issues
                                .push(Issue::error("object-gid", format!("object {}: {m}", o.id))),
                        }
                        ("tile", Vec::new())
                    } else {
                        if o.width <= 0.0 || o.height <= 0.0 {
                            issues.push(Issue::warning(
                                "object-empty",
                                format!("rectangle object {} has zero size", o.id),
                            ));
                        }
                        ("rect", Vec::new())
                    };
                    objects.push(ExObject {
                        id: o.id,
                        name: o.name.clone(),
                        class: if o.class.is_empty() {
                            o.kind.clone()
                        } else {
                            o.class.clone()
                        },
                        shape,
                        x: o.x,
                        // Tile objects are anchored bottom-left in Tiled; normalize to top-left.
                        y: if shape == "tile" { o.y - o.height } else { o.y },
                        w: o.width,
                        h: o.height,
                        rotation: o.rotation,
                        tile,
                        points,
                        props: props_map(&o.properties),
                    });
                }
                layers.push(ExLayer {
                    name: path,
                    kind: "objects",
                    visible: layer.visible,
                    origin: [0, 0],
                    width: 0,
                    height: 0,
                    cells: Vec::new(),
                    objects,
                });
            }
            "imagelayer" => {}
            other => issues.push(Issue::warning(
                "layer-type",
                format!("layer {path:?} has unknown type {other:?}"),
            )),
        }
    }
    let errors = error_count(&issues);
    Analysis {
        ok: errors == 0,
        errors,
        stats,
        issues,
        export: Export {
            format: "lvx-tiled-export",
            width: map.width,
            height: map.height,
            tile_width: map.tilewidth,
            tile_height: map.tileheight,
            tilesets,
            layers,
        },
    }
}

fn tile_layer(
    map: &TmjMap,
    layer: &TmjLayer,
    path: &str,
    resolver: &Resolver,
    issues: &mut Vec<Issue>,
    stats: &mut Stats,
) -> Option<ExLayer> {
    let enc = layer.encoding.as_deref();
    let comp = layer.compression.as_deref();
    // Collect (origin x, origin y, w, h, gids) pieces: one for finite maps, many chunks otherwise.
    let mut pieces = Vec::new();
    if let Some(chunks) = &layer.chunks {
        for c in chunks {
            match decode_data(&c.data, enc, comp) {
                Ok(d) => pieces.push((c.x, c.y, c.width, c.height, d)),
                Err(e) => issues.push(Issue::error(
                    "layer-data",
                    format!("{path:?} chunk ({}, {}): {e}", c.x, c.y),
                )),
            }
        }
    } else if let Some(data) = &layer.data {
        let (w, h) = if layer.width > 0 {
            (layer.width, layer.height)
        } else {
            (map.width, map.height)
        };
        match decode_data(data, enc, comp) {
            Ok(d) => pieces.push((layer.x, layer.y, w, h, d)),
            Err(e) => {
                issues.push(Issue::error("layer-data", format!("{path:?}: {e}")));
                return None;
            }
        }
    } else {
        issues.push(Issue::error(
            "layer-data",
            format!("tile layer {path:?} has no data"),
        ));
        return None;
    }
    if pieces.is_empty() {
        return None;
    }
    let x0 = pieces.iter().map(|p| p.0).min().unwrap_or(0);
    let y0 = pieces.iter().map(|p| p.1).min().unwrap_or(0);
    let x1 = pieces.iter().map(|p| p.0 + p.2 as i64).max().unwrap_or(0);
    let y1 = pieces.iter().map(|p| p.1 + p.3 as i64).max().unwrap_or(0);
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut cells = vec![0u32; w as usize * h as usize];
    let mut bad = 0usize;
    for (px, py, pw, ph, gids) in &pieces {
        if gids.len() != (*pw as usize) * (*ph as usize) {
            issues.push(Issue::error(
                "layer-size",
                format!(
                    "{path:?}: {} tiles of data for a {pw}x{ph} area",
                    gids.len()
                ),
            ));
            continue;
        }
        for (i, &raw) in gids.iter().enumerate() {
            let (cx, cy) = (
                (i % *pw as usize) as i64 + px - x0,
                (i / *pw as usize) as i64 + py - y0,
            );
            match resolver.pack(raw) {
                Ok(0) => {}
                Ok(p) => {
                    stats.filled_cells += 1;
                    if raw & (FLIP_H | FLIP_V | FLIP_D | ROT_HEX) != 0 {
                        stats.flipped_cells += 1;
                    }
                    cells[cy as usize * w as usize + cx as usize] = p;
                }
                Err(m) => {
                    bad += 1;
                    if bad <= 5 {
                        issues.push(Issue::error(
                            "tile-gid",
                            format!("{path:?} cell ({cx}, {cy}): {m}"),
                        ));
                    }
                }
            }
        }
    }
    if bad > 5 {
        issues.push(Issue::error(
            "tile-gid",
            format!("{path:?}: {} more invalid gids", bad - 5),
        ));
    }
    Some(ExLayer {
        name: path.to_string(),
        kind: "tiles",
        visible: layer.visible,
        origin: [x0, y0],
        width: w,
        height: h,
        cells,
        objects: Vec::new(),
    })
}

/// Compact binary export: `LVXT`, u32 version, map w/h, tile w/h, tile-layer count, then
/// per tile layer: u16 name length, name, i32 origin x/y, u32 w/h, w*h u32 cells (all LE).
pub fn export_binary(ex: &Export) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"LVXT");
    let tiles: Vec<&ExLayer> = ex.layers.iter().filter(|l| l.kind == "tiles").collect();
    for v in [
        1,
        ex.width,
        ex.height,
        ex.tile_width,
        ex.tile_height,
        tiles.len() as u32,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for l in tiles {
        let name = l.name.as_bytes();
        out.extend_from_slice(&(name.len().min(u16::MAX as usize) as u16).to_le_bytes());
        out.extend_from_slice(&name[..name.len().min(u16::MAX as usize)]);
        out.extend_from_slice(&(l.origin[0] as i32).to_le_bytes());
        out.extend_from_slice(&(l.origin[1] as i32).to_le_bytes());
        out.extend_from_slice(&l.width.to_le_bytes());
        out.extend_from_slice(&l.height.to_le_bytes());
        for c in &l.cells {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out
}

/// Convert a finite map into the neutral level format: tile layers keep raw gids (flip flags
/// included), object layers become entities (class/type → entity type).
pub fn to_level(map: &TmjMap, name: &str) -> Result<Level> {
    if map.infinite {
        return Err(LvxError::Invalid(
            "infinite maps cannot be converted to a fixed-size level".into(),
        ));
    }
    let mut layers = Vec::new();
    let mut stack: Vec<&TmjLayer> = map.layers.iter().rev().collect();
    while let Some(l) = stack.pop() {
        match l.kind.as_str() {
            "group" => stack.extend(l.layers.iter().rev()),
            "tilelayer" => {
                let data = l
                    .data
                    .as_ref()
                    .ok_or_else(|| LvxError::Invalid(format!("layer {:?} has no data", l.name)))?;
                let cells = decode_data(data, l.encoding.as_deref(), l.compression.as_deref())?;
                if cells.len() != (map.width * map.height) as usize {
                    return Err(LvxError::Invalid(format!(
                        "layer {:?} size mismatch",
                        l.name
                    )));
                }
                layers.push(Layer::Grid {
                    name: l.name.clone(),
                    cells,
                });
            }
            "objectgroup" => {
                let entities = l
                    .objects
                    .iter()
                    .map(|o| Entity {
                        id: o.id,
                        kind: if o.class.is_empty() {
                            o.kind.clone()
                        } else {
                            o.class.clone()
                        },
                        x: o.x,
                        y: o.y,
                        w: o.width,
                        h: o.height,
                        props: props_map(&o.properties),
                    })
                    .collect();
                layers.push(Layer::Entities {
                    name: l.name.clone(),
                    entities,
                });
            }
            _ => {}
        }
    }
    if map.tilewidth != map.tileheight {
        return Err(LvxError::Invalid("neutral levels need square tiles".into()));
    }
    let name = map
        .properties
        .iter()
        .find(|p| p.name == "lvx_name")
        .and_then(|p| p.value.as_str())
        .unwrap_or(name);
    Ok(Level::new(
        name,
        map.tilewidth,
        map.width,
        map.height,
        layers,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{base64_encode, deflate};

    fn map_with(data: serde_json::Value, extra: &str) -> TmjMap {
        let text = format!(
            r#"{{"orientation":"orthogonal","width":2,"height":2,"tilewidth":16,"tileheight":16,
            "tilesets":[{{"firstgid":1,"name":"a","tilecount":4}},{{"firstgid":5,"name":"b","tilecount":2}}],
            "layers":[{{"type":"tilelayer","name":"g","width":2,"height":2,"data":{data}{extra}}}]}}"#
        );
        parse(&text).unwrap()
    }

    #[test]
    fn decodes_zlib_and_gzip_with_flags() {
        let gids = [1u32, 5 | FLIP_H, 0, 6 | FLIP_V | FLIP_D];
        let bytes: Vec<u8> = gids.iter().flat_map(|g| g.to_le_bytes()).collect();
        for (gz, name) in [(false, "zlib"), (true, "gzip")] {
            let s = base64_encode(&deflate(&bytes, gz));
            let m = map_with(
                serde_json::Value::String(s),
                &format!(r#","encoding":"base64","compression":"{name}""#),
            );
            let a = analyze(&m);
            assert!(a.ok, "{:?}", a.issues);
            let cells = &a.export.layers[0].cells;
            assert_eq!(cells[0], 1);
            assert_eq!(cells[1], 1 << 24 | 1 << 20 | 1);
            assert_eq!(cells[2], 0);
            assert_eq!(cells[3], 1 << 24 | 6 << 20 | 2);
            assert_eq!(a.stats.flipped_cells, 2);
        }
    }

    #[test]
    fn flags_out_of_range_gids_and_bad_size() {
        let a = analyze(&map_with(serde_json::json!([1, 7, 0, 0]), ""));
        assert!(!a.ok);
        assert!(a.issues.iter().any(|i| i.code == "tile-gid"));
        let a = analyze(&map_with(serde_json::json!([1, 2, 3]), ""));
        assert!(a.issues.iter().any(|i| i.code == "layer-size"));
    }
}
