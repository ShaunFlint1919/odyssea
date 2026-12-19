//! `lvx-convert`: a neutral level format plus converters to and from Tiled (TMJ) and LDtk.
//!
//! Neutral format (`"format": "lvx-level"`): square tiles, a fixed `width`×`height` grid and
//! an ordered list of layers (bottom first), each either a `grid` of u32 cells or a list of
//! `entities` (id, type, pixel x/y/w/h, JSON props). Converting neutral → editor → neutral
//! is lossless up to entity id renumbering (ids become 1.. in layer order: LDtk has no
//! numeric ids), which [`canonicalize`] applies before comparing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::common::{base64_encode, deflate, error_count, hash3, Issue, LvxError, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub id: u32,
    #[serde(rename = "type")]
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub props: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Layer {
    Grid { name: String, cells: Vec<u32> },
    Entities { name: String, entities: Vec<Entity> },
}

impl Layer {
    pub fn name(&self) -> &str {
        match self {
            Layer::Grid { name, .. } | Layer::Entities { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub tile_size: u32,
    pub width: u32,
    pub height: u32,
    pub layers: Vec<Layer>,
}

impl Level {
    pub fn new(name: &str, tile_size: u32, width: u32, height: u32, layers: Vec<Layer>) -> Level {
        Level {
            format: "lvx-level".into(),
            version: 1,
            name: name.into(),
            tile_size,
            width,
            height,
            layers,
        }
    }
}

/// Source/target formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Neutral,
    Tiled,
    Ldtk,
}

impl std::str::FromStr for Format {
    type Err = LvxError;
    fn from_str(s: &str) -> Result<Format> {
        match s {
            "neutral" | "lvx" => Ok(Format::Neutral),
            "tiled" | "tmj" => Ok(Format::Tiled),
            "ldtk" => Ok(Format::Ldtk),
            _ => Err(LvxError::Invalid(format!(
                "unknown format {s:?} (neutral|tiled|ldtk)"
            ))),
        }
    }
}

/// Guess the format of a parsed JSON document.
pub fn detect(v: &Value) -> Option<Format> {
    let o = v.as_object()?;
    if o.get("format").and_then(Value::as_str) == Some("lvx-level") {
        Some(Format::Neutral)
    } else if o.contains_key("defs") && (o.contains_key("levels") || o.contains_key("worlds")) {
        Some(Format::Ldtk)
    } else if o.contains_key("tilewidth") && o.contains_key("layers") {
        Some(Format::Tiled)
    } else {
        None
    }
}

/// Structural checks on a neutral level.
pub fn validate(l: &Level) -> Vec<Issue> {
    let mut out = Vec::new();
    if l.tile_size == 0 || l.width == 0 || l.height == 0 {
        out.push(Issue::error(
            "level-size",
            "tile_size, width and height must be positive",
        ));
    }
    let n = (l.width * l.height) as usize;
    let mut names = BTreeSet::new();
    for layer in &l.layers {
        if !names.insert(layer.name()) {
            out.push(Issue::error(
                "layer-name-dup",
                format!("duplicate layer name {:?}", layer.name()),
            ));
        }
        match layer {
            Layer::Grid { name, cells } if cells.len() != n => out.push(Issue::error(
                "grid-size",
                format!("layer {name:?}: {} cells, expected {n}", cells.len()),
            )),
            Layer::Entities { name, entities } => {
                for e in entities {
                    if e.kind.is_empty() {
                        out.push(Issue::error(
                            "entity-type",
                            format!("{name}: entity {} has no type", e.id),
                        ));
                    }
                    if !(e.x.is_finite() && e.y.is_finite() && e.w >= 0.0 && e.h >= 0.0) {
                        out.push(Issue::error(
                            "entity-rect",
                            format!("{name}: entity {} has an invalid rectangle", e.id),
                        ));
                    }
                    for (k, v) in &e.props {
                        if v.is_null() {
                            out.push(Issue::error(
                                "prop-null",
                                format!("{name}: entity {} prop {k:?} is null", e.id),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Renumber entity ids 1.. in layer order.
pub fn canonicalize(l: &Level) -> Level {
    let mut c = l.clone();
    let mut id = 1;
    for layer in &mut c.layers {
        if let Layer::Entities { entities, .. } = layer {
            for e in entities {
                e.id = id;
                id += 1;
            }
        }
    }
    c
}

/// Tile-layer data encoding for Tiled output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TiledEncoding {
    Csv,
    Zlib,
    Gzip,
}

fn tiled_prop(name: &str, v: &Value) -> Value {
    match v {
        Value::Bool(_) => json!({"name": name, "type": "bool", "value": v}),
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            json!({"name": name, "type": "int", "value": v})
        }
        Value::Number(_) => json!({"name": name, "type": "float", "value": v}),
        Value::String(_) => json!({"name": name, "type": "string", "value": v}),
        _ => {
            json!({"name": name, "type": "string", "propertytype": "lvx-json", "value": v.to_string()})
        }
    }
}

/// Neutral → Tiled TMJ (one synthetic tileset covering every used gid).
pub fn to_tiled(l: &Level, enc: TiledEncoding) -> Value {
    let max_gid = l
        .layers
        .iter()
        .filter_map(|x| match x {
            Layer::Grid { cells, .. } => cells.iter().map(|c| c & crate::tiled::GID_MASK).max(),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(1);
    let columns = max_gid.min(16);
    let rows = max_gid.div_ceil(columns);
    let mut layers = Vec::new();
    let mut next_obj = 1;
    for (i, layer) in l.layers.iter().enumerate() {
        let id = i + 1;
        match layer {
            Layer::Grid { name, cells } => {
                let mut v = json!({"type": "tilelayer", "id": id, "name": name, "x": 0, "y": 0,
                    "width": l.width, "height": l.height, "opacity": 1, "visible": true});
                if enc == TiledEncoding::Csv {
                    v["data"] = json!(cells);
                } else {
                    let bytes: Vec<u8> = cells.iter().flat_map(|c| c.to_le_bytes()).collect();
                    let gz = enc == TiledEncoding::Gzip;
                    v["data"] = Value::String(base64_encode(&deflate(&bytes, gz)));
                    v["encoding"] = json!("base64");
                    v["compression"] = json!(if gz { "gzip" } else { "zlib" });
                }
                layers.push(v);
            }
            Layer::Entities { name, entities } => {
                let objects: Vec<Value> = entities
                    .iter()
                    .map(|e| {
                        next_obj = next_obj.max(e.id + 1);
                        let props: Vec<Value> = e.props.iter().map(|(k, v)| tiled_prop(k, v)).collect();
                        let mut o = json!({"id": e.id, "name": "", "type": e.kind, "x": e.x, "y": e.y,
                            "width": e.w, "height": e.h, "rotation": 0, "visible": true});
                        if !props.is_empty() {
                            o["properties"] = Value::Array(props);
                        }
                        o
                    })
                    .collect();
                layers.push(
                    json!({"type": "objectgroup", "id": id, "name": name, "draworder": "topdown",
                    "x": 0, "y": 0, "opacity": 1, "visible": true, "objects": objects}),
                );
            }
        }
    }
    let ts = l.tile_size;
    json!({
        "type": "map", "version": "1.10", "tiledversion": "1.10.2", "orientation": "orthogonal",
        "renderorder": "right-down", "infinite": false, "compressionlevel": -1,
        "width": l.width, "height": l.height, "tilewidth": ts, "tileheight": ts,
        "nextlayerid": l.layers.len() + 1, "nextobjectid": next_obj,
        "properties": [{"name": "lvx_name", "type": "string", "value": l.name}],
        "tilesets": [{"firstgid": 1, "name": "lvx-tiles", "tilecount": max_gid, "columns": columns,
            "tilewidth": ts, "tileheight": ts, "margin": 0, "spacing": 0, "image": "tiles.png",
            "imagewidth": columns * ts, "imageheight": rows * ts}],
        "layers": layers,
    })
}

fn ldtk_type(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "Bool",
        Value::Number(n) if n.is_i64() || n.is_u64() => "Int",
        Value::Number(_) => "Float",
        Value::Object(m) if m.contains_key("entityIid") => "EntityRef",
        Value::Array(_) => "Array<String>",
        _ => "String",
    }
}

/// Deterministic UUID-shaped iid from the seed and a salt.
pub fn make_iid(seed: u64, salt: &str, n: u64) -> String {
    let a = hash3(
        seed,
        crate::common::fnv1a(salt.as_bytes()) as i64,
        n as i64,
        1,
    );
    let b = hash3(
        seed,
        crate::common::fnv1a(salt.as_bytes()) as i64,
        n as i64,
        2,
    );
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        (b >> 48) & 0x3fff | 0x8000,
        b & 0xffff_ffff_ffff
    )
}

/// (uid, width, height, field name → LDtk type) per entity type.
type EntityDefInfo = (i64, f64, f64, BTreeMap<String, &'static str>);

/// Neutral → LDtk project with one level. Entity positions must be whole pixels.
pub fn to_ldtk(l: &Level, seed: u64) -> Result<Value> {
    let g = l.tile_size;
    let mut layer_defs = Vec::new();
    let mut entity_defs: BTreeMap<String, EntityDefInfo> = BTreeMap::new();
    for layer in &l.layers {
        if let Layer::Entities { entities, .. } = layer {
            for e in entities {
                if e.x.fract() != 0.0
                    || e.y.fract() != 0.0
                    || e.w.fract() != 0.0
                    || e.h.fract() != 0.0
                {
                    return Err(LvxError::Invalid(format!(
                        "entity {} has fractional pixels; LDtk needs integers",
                        e.id
                    )));
                }
                let n = entity_defs.len() as i64;
                let d = entity_defs.entry(e.kind.clone()).or_insert((
                    100 + n,
                    e.w,
                    e.h,
                    BTreeMap::new(),
                ));
                for (k, v) in &e.props {
                    d.3.entry(k.clone()).or_insert(ldtk_type(v));
                }
            }
        }
    }
    let mut field_uid = 1000;
    let mut field_uids: BTreeMap<(String, String), i64> = BTreeMap::new();
    let entities_json: Vec<Value> = entity_defs
        .iter()
        .map(|(name, (uid, w, h, fields))| {
            let fds: Vec<Value> = fields
                .iter()
                .map(|(f, t)| {
                    field_uid += 1;
                    field_uids.insert((name.clone(), f.clone()), field_uid);
                    json!({"identifier": f, "uid": field_uid, "__type": t, "canBeNull": true, "isArray": t.starts_with("Array")})
                })
                .collect();
            json!({"identifier": name, "uid": uid, "width": w, "height": h, "pivotX": 0, "pivotY": 0, "color": "#BE4A2F", "fieldDefs": fds})
        })
        .collect();
    let level_iid = make_iid(seed, "level", 0);
    let mut instances = Vec::new();
    // LDtk lists the top-most layer first.
    for (i, layer) in l.layers.iter().enumerate().rev() {
        let uid = i as i64 + 1;
        let li_iid = make_iid(seed, "layer", uid as u64);
        let mut inst = json!({"__identifier": layer.name(), "__cWid": l.width, "__cHei": l.height,
            "__gridSize": g, "__opacity": 1, "__pxTotalOffsetX": 0, "__pxTotalOffsetY": 0,
            "iid": li_iid, "levelId": 0, "layerDefUid": uid, "pxOffsetX": 0, "pxOffsetY": 0,
            "visible": true, "intGridCsv": [], "autoLayerTiles": [], "gridTiles": [], "entityInstances": []});
        match layer {
            Layer::Grid { name, cells } => {
                let vals: BTreeSet<u32> = cells.iter().copied().filter(|&c| c != 0).collect();
                let igv: Vec<Value> = vals
                    .iter()
                    .map(|v| json!({"value": v, "identifier": format!("v{v}"), "color": "#888888"}))
                    .collect();
                layer_defs.push((uid, json!({"identifier": name, "uid": uid, "type": "IntGrid", "gridSize": g, "intGridValues": igv})));
                inst["__type"] = json!("IntGrid");
                inst["intGridCsv"] = json!(cells);
            }
            Layer::Entities { name, entities } => {
                layer_defs.push((
                    uid,
                    json!({"identifier": name, "uid": uid, "type": "Entities", "gridSize": g}),
                ));
                inst["__type"] = json!("Entities");
                let ents: Vec<Value> = entities
                    .iter()
                    .map(|e| {
                        let (duid, _, _, fields) = &entity_defs[&e.kind];
                        let fis: Vec<Value> = fields
                            .iter()
                            .map(|(f, t)| {
                                json!({"__identifier": f, "__type": t, "__value": e.props.get(f).cloned().unwrap_or(Value::Null),
                                    "defUid": field_uids[&(e.kind.clone(), f.clone())]})
                            })
                            .collect();
                        json!({"__identifier": e.kind, "__grid": [(e.x as i64) / g as i64, (e.y as i64) / g as i64],
                            "__pivot": [0, 0], "iid": make_iid(seed, "entity", e.id as u64), "defUid": duid,
                            "px": [e.x as i64, e.y as i64], "width": e.w as i64, "height": e.h as i64, "fieldInstances": fis})
                    })
                    .collect();
                inst["entityInstances"] = Value::Array(ents);
            }
        }
        instances.push(inst);
    }
    layer_defs.sort_by_key(|(u, _)| std::cmp::Reverse(*u));
    Ok(json!({
        "jsonVersion": "1.5.3", "worldLayout": "Free", "worldGridWidth": l.width * g, "worldGridHeight": l.height * g,
        "defaultGridSize": g, "bgColor": "#40465B", "externalLevels": false,
        "defs": {"layers": layer_defs.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), "entities": entities_json,
            "tilesets": [], "enums": [], "externalEnums": [], "levelFields": []},
        "levels": [{"identifier": l.name, "iid": level_iid, "uid": 0, "worldX": 0, "worldY": 0, "worldDepth": 0,
            "pxWid": l.width * g, "pxHei": l.height * g, "fieldInstances": [], "layerInstances": instances}],
    }))
}

/// Load any supported document as a neutral level.
pub fn load_any(
    text: &str,
    from: Option<Format>,
    level: Option<&str>,
    default_name: &str,
) -> Result<Level> {
    let v: Value = crate::common::parse_json(text)?;
    let fmt = from
        .or_else(|| detect(&v))
        .ok_or_else(|| LvxError::Parse("cannot detect input format".into()))?;
    match fmt {
        Format::Neutral => serde_json::from_value(v).map_err(|e| LvxError::Parse(e.to_string())),
        Format::Tiled => {
            let m: crate::tiled::TmjMap =
                serde_json::from_value(v).map_err(|e| LvxError::Parse(e.to_string()))?;
            crate::tiled::to_level(&m, default_name)
        }
        Format::Ldtk => {
            let p: crate::ldtk::Project =
                serde_json::from_value(v).map_err(|e| LvxError::Parse(e.to_string()))?;
            crate::ldtk::to_level(&p, level)
        }
    }
}

/// Write a level in the target format as pretty JSON.
pub fn emit(l: &Level, to: Format, enc: TiledEncoding, seed: u64) -> Result<String> {
    let v = match to {
        Format::Neutral => serde_json::to_value(l).map_err(|e| LvxError::Parse(e.to_string()))?,
        Format::Tiled => to_tiled(l, enc),
        Format::Ldtk => to_ldtk(l, seed)?,
    };
    Ok(crate::common::to_json(&v))
}

/// Round-trip result for one editor format.
#[derive(Debug, Serialize)]
pub struct RoundTrip {
    pub target: &'static str,
    pub ok: bool,
    pub detail: String,
}

fn first_diff(a: &Level, b: &Level) -> String {
    if a.name != b.name || a.width != b.width || a.height != b.height || a.tile_size != b.tile_size
    {
        return "header differs".into();
    }
    if a.layers.len() != b.layers.len() {
        return format!("{} layers became {}", a.layers.len(), b.layers.len());
    }
    for (x, y) in a.layers.iter().zip(&b.layers) {
        if x != y {
            return format!("layer {:?} differs", x.name());
        }
    }
    "identical".into()
}

/// neutral → editor → neutral for Tiled (all encodings) and LDtk.
pub fn round_trips(l: &Level, seed: u64) -> Vec<RoundTrip> {
    let want = canonicalize(l);
    let mut out = Vec::new();
    for (target, fmt, enc) in [
        ("tiled-csv", Format::Tiled, TiledEncoding::Csv),
        ("tiled-zlib", Format::Tiled, TiledEncoding::Zlib),
        ("tiled-gzip", Format::Tiled, TiledEncoding::Gzip),
        ("ldtk", Format::Ldtk, TiledEncoding::Csv),
    ] {
        let res = emit(l, fmt, enc, seed).and_then(|t| load_any(&t, Some(fmt), None, &l.name));
        out.push(match res {
            Ok(back) => {
                let back = canonicalize(&back);
                RoundTrip {
                    target,
                    ok: back == want,
                    detail: first_diff(&want, &back),
                }
            }
            Err(e) => RoundTrip {
                target,
                ok: false,
                detail: e.to_string(),
            },
        });
    }
    out
}

/// True when validation finds no errors.
pub fn is_valid(l: &Level) -> bool {
    error_count(&validate(l)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Level {
        let mut props = BTreeMap::new();
        props.insert("hp".into(), json!(12));
        props.insert("speed".into(), json!(1.5));
        props.insert("boss".into(), json!(true));
        props.insert("label".into(), json!("gate"));
        props.insert("link".into(), json!({"entityIid": "x"}));
        Level::new(
            "test",
            8,
            3,
            2,
            vec![
                Layer::Grid {
                    name: "ground".into(),
                    cells: vec![1, 2, 0, 0, 3, 0x8000_0001],
                },
                Layer::Entities {
                    name: "things".into(),
                    entities: vec![
                        Entity {
                            id: 7,
                            kind: "Spawner".into(),
                            x: 8.0,
                            y: 0.0,
                            w: 8.0,
                            h: 8.0,
                            props,
                        },
                        Entity {
                            id: 9,
                            kind: "Coin".into(),
                            x: 16.0,
                            y: 8.0,
                            w: 4.0,
                            h: 4.0,
                            props: BTreeMap::new(),
                        },
                    ],
                },
            ],
        )
    }

    #[test]
    fn round_trips_are_lossless() {
        let l = sample();
        assert!(is_valid(&l));
        for rt in round_trips(&l, 3) {
            assert!(rt.ok, "{}: {}", rt.target, rt.detail);
        }
    }

    #[test]
    fn fractional_positions_fail_ldtk_and_seed_is_stable() {
        let mut l = sample();
        if let Layer::Entities { entities, .. } = &mut l.layers[1] {
            entities[0].x = 8.5;
        }
        let rts = round_trips(&l, 3);
        assert!(rts
            .iter()
            .find(|r| r.target == "ldtk")
            .is_some_and(|r| !r.ok));
        assert!(rts
            .iter()
            .filter(|r| r.target.starts_with("tiled"))
            .all(|r| r.ok));
        assert_eq!(make_iid(5, "a", 1), make_iid(5, "a", 1));
        assert_ne!(make_iid(5, "a", 1), make_iid(6, "a", 1));
    }
}
