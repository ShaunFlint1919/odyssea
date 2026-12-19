//! `lvx-ldtk`: LDtk project (JSON) reader, validator and neutral-format exporter.
//!
//! Checks: IntGrid CSV sizes and undefined IntGrid values, unknown layer/entity definition
//! uids, duplicate iids, missing or null required entity fields, dangling `EntityRef` fields
//! (single or array), entities outside their level, level sizes that are not a multiple of
//! the grid, and overlapping levels in `Free`/`GridVania` world layouts (sort + sweep).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::common::{error_count, Issue, LvxError, Result};
use crate::convert::{Entity, Layer, Level};

#[derive(Debug, Deserialize)]
pub struct Project {
    #[serde(rename = "jsonVersion", default)]
    pub json_version: String,
    #[serde(rename = "worldLayout", default)]
    pub world_layout: Option<String>,
    pub defs: Defs,
    #[serde(default)]
    pub levels: Vec<LevelJ>,
    #[serde(default)]
    pub worlds: Vec<World>,
}

#[derive(Debug, Deserialize)]
pub struct World {
    #[serde(default)]
    pub identifier: String,
    #[serde(rename = "worldLayout", default)]
    pub world_layout: Option<String>,
    #[serde(default)]
    pub levels: Vec<LevelJ>,
}

#[derive(Debug, Deserialize)]
pub struct Defs {
    #[serde(default)]
    pub layers: Vec<LayerDef>,
    #[serde(default)]
    pub entities: Vec<EntityDef>,
}

#[derive(Debug, Deserialize)]
pub struct LayerDef {
    pub identifier: String,
    pub uid: i64,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "gridSize", default)]
    pub grid_size: u32,
    #[serde(rename = "intGridValues", default)]
    pub int_grid_values: Vec<IntGridValue>,
}

#[derive(Debug, Deserialize)]
pub struct IntGridValue {
    pub value: i64,
    #[serde(default)]
    pub identifier: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct EntityDef {
    pub identifier: String,
    pub uid: i64,
    #[serde(rename = "fieldDefs", default)]
    pub field_defs: Vec<FieldDef>,
}

#[derive(Debug, Deserialize)]
pub struct FieldDef {
    pub identifier: String,
    pub uid: i64,
    #[serde(rename = "__type", default)]
    pub kind: String,
    #[serde(rename = "canBeNull", default)]
    pub can_be_null: bool,
}

#[derive(Debug, Deserialize)]
pub struct LevelJ {
    pub identifier: String,
    #[serde(default)]
    pub iid: String,
    #[serde(rename = "worldX", default)]
    pub world_x: i64,
    #[serde(rename = "worldY", default)]
    pub world_y: i64,
    #[serde(rename = "pxWid")]
    pub px_wid: i64,
    #[serde(rename = "pxHei")]
    pub px_hei: i64,
    #[serde(rename = "layerInstances", default)]
    pub layer_instances: Option<Vec<LayerInst>>,
}

#[derive(Debug, Deserialize)]
pub struct LayerInst {
    #[serde(rename = "__identifier")]
    pub identifier: String,
    #[serde(rename = "__type")]
    pub kind: String,
    #[serde(rename = "__cWid")]
    pub c_wid: i64,
    #[serde(rename = "__cHei")]
    pub c_hei: i64,
    #[serde(rename = "__gridSize")]
    pub grid_size: i64,
    #[serde(default)]
    pub iid: String,
    #[serde(rename = "layerDefUid")]
    pub layer_def_uid: i64,
    #[serde(rename = "intGridCsv", default)]
    pub int_grid_csv: Vec<i64>,
    #[serde(rename = "entityInstances", default)]
    pub entity_instances: Vec<EntityInst>,
}

#[derive(Debug, Deserialize)]
pub struct EntityInst {
    #[serde(rename = "__identifier")]
    pub identifier: String,
    #[serde(default)]
    pub iid: String,
    #[serde(rename = "defUid")]
    pub def_uid: i64,
    pub px: [i64; 2],
    #[serde(default)]
    pub width: i64,
    #[serde(default)]
    pub height: i64,
    #[serde(rename = "fieldInstances", default)]
    pub field_instances: Vec<FieldInst>,
}

#[derive(Debug, Deserialize)]
pub struct FieldInst {
    #[serde(rename = "__identifier")]
    pub identifier: String,
    #[serde(rename = "__type", default)]
    pub kind: String,
    #[serde(rename = "__value", default)]
    pub value: serde_json::Value,
    #[serde(rename = "defUid")]
    pub def_uid: i64,
}

pub fn parse(text: &str) -> Result<Project> {
    crate::common::parse_json(text)
}

/// All levels with the world layout that governs them.
pub fn all_levels(p: &Project) -> Vec<(&LevelJ, Option<&str>)> {
    let mut v: Vec<_> = p
        .levels
        .iter()
        .map(|l| (l, p.world_layout.as_deref()))
        .collect();
    for w in &p.worlds {
        v.extend(w.levels.iter().map(|l| (l, w.world_layout.as_deref())));
    }
    v
}

#[derive(Debug, Default, Serialize)]
pub struct Stats {
    pub levels: usize,
    pub layers: usize,
    pub entities: usize,
    pub intgrid_cells: usize,
    pub entity_refs: usize,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub ok: bool,
    pub errors: usize,
    pub stats: Stats,
    pub issues: Vec<Issue>,
}

/// Collect EntityRef iids (single or array) from a field value.
fn refs_in(v: &serde_json::Value, out: &mut Vec<(String, Option<String>)>) {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(e) = m.get("entityIid").and_then(|e| e.as_str()) {
                let lvl = m
                    .get("levelIid")
                    .and_then(|l| l.as_str())
                    .map(str::to_string);
                out.push((e.to_string(), lvl));
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| refs_in(x, out)),
        _ => {}
    }
}

/// Validate a whole project.
pub fn analyze(p: &Project) -> Analysis {
    let mut issues = Vec::new();
    let mut st = Stats::default();
    let layer_defs: HashMap<i64, &LayerDef> = p.defs.layers.iter().map(|d| (d.uid, d)).collect();
    let entity_defs: HashMap<i64, &EntityDef> =
        p.defs.entities.iter().map(|d| (d.uid, d)).collect();
    let levels = all_levels(p);
    // Pass 1: every iid (levels, layers, entities) and which level each entity lives in.
    let mut all_iids: Vec<(&str, &'static str)> = Vec::new();
    let mut entity_level: HashMap<&str, &str> = HashMap::new();
    for (l, _) in &levels {
        all_iids.push((&l.iid, "level"));
        for li in l.layer_instances.iter().flatten() {
            all_iids.push((&li.iid, "layer"));
            for e in &li.entity_instances {
                all_iids.push((&e.iid, "entity"));
                entity_level.insert(&e.iid, &l.iid);
            }
        }
    }
    let mut seen: HashSet<&str> = HashSet::with_capacity(all_iids.len());
    for (iid, what) in all_iids {
        if !iid.is_empty() && !seen.insert(iid) {
            issues.push(Issue::error(
                "iid-dup",
                format!("duplicate iid {iid:?} ({what})"),
            ));
        }
    }
    let level_iids: HashSet<&str> = levels.iter().map(|(l, _)| l.iid.as_str()).collect();
    // Pass 2: per-level structure.
    let mut refs = Vec::new();
    for (l, _) in &levels {
        st.levels += 1;
        let Some(insts) = &l.layer_instances else {
            issues.push(Issue::warning(
                "external-level",
                format!(
                    "level {:?} has no layerInstances (separate level files?)",
                    l.identifier
                ),
            ));
            continue;
        };
        for li in insts {
            st.layers += 1;
            let at = format!("{}/{}", l.identifier, li.identifier);
            let Some(def) = layer_defs.get(&li.layer_def_uid) else {
                issues.push(Issue::error(
                    "layer-def",
                    format!("{at}: unknown layerDefUid {}", li.layer_def_uid),
                ));
                continue;
            };
            if li.grid_size > 0 && (l.px_wid % li.grid_size != 0 || l.px_hei % li.grid_size != 0) {
                issues.push(Issue::warning(
                    "grid-align",
                    format!(
                        "{at}: level size {}x{} not a multiple of grid {}",
                        l.px_wid, l.px_hei, li.grid_size
                    ),
                ));
            }
            if li.kind == "IntGrid" {
                let want = (li.c_wid * li.c_hei) as usize;
                if li.int_grid_csv.len() != want {
                    issues.push(Issue::error(
                        "intgrid-size",
                        format!(
                            "{at}: intGridCsv has {} values, expected {want}",
                            li.int_grid_csv.len()
                        ),
                    ));
                }
                let defined: HashSet<i64> = def.int_grid_values.iter().map(|v| v.value).collect();
                let mut bad = BTreeMap::new();
                for &v in &li.int_grid_csv {
                    if v != 0 {
                        st.intgrid_cells += 1;
                        if !defined.contains(&v) {
                            *bad.entry(v).or_insert(0usize) += 1;
                        }
                    }
                }
                for (v, n) in bad {
                    issues.push(Issue::error(
                        "intgrid-value",
                        format!(
                            "{at}: value {v} used {n}x but not defined in layer {:?}",
                            def.identifier
                        ),
                    ));
                }
            }
            for e in &li.entity_instances {
                st.entities += 1;
                let who = format!("{at}/{}({})", e.identifier, e.iid);
                if e.px[0] < 0 || e.px[1] < 0 || e.px[0] > l.px_wid || e.px[1] > l.px_hei {
                    issues.push(Issue::warning(
                        "entity-bounds",
                        format!("{who} at {:?} outside level", e.px),
                    ));
                }
                let Some(ed) = entity_defs.get(&e.def_uid) else {
                    issues.push(Issue::error(
                        "entity-def",
                        format!("{who}: unknown entity defUid {}", e.def_uid),
                    ));
                    continue;
                };
                let by_def: HashMap<i64, &FieldInst> =
                    e.field_instances.iter().map(|f| (f.def_uid, f)).collect();
                for fd in &ed.field_defs {
                    match by_def.get(&fd.uid) {
                        None => issues.push(Issue::error(
                            "missing-field",
                            format!("{who}: field {:?} missing", fd.identifier),
                        )),
                        Some(f) if f.value.is_null() && !fd.can_be_null => {
                            issues.push(Issue::error(
                                "required-field",
                                format!("{who}: required field {:?} is null", fd.identifier),
                            ))
                        }
                        _ => {}
                    }
                }
                for f in &e.field_instances {
                    if !ed.field_defs.iter().any(|d| d.uid == f.def_uid) {
                        issues.push(Issue::warning(
                            "unknown-field",
                            format!("{who}: field {:?} not in definition", f.identifier),
                        ));
                    }
                    if f.kind.contains("EntityRef") {
                        let mut found = Vec::new();
                        refs_in(&f.value, &mut found);
                        for (target, lvl) in found {
                            refs.push((who.clone(), f.identifier.clone(), target, lvl));
                        }
                    }
                }
            }
        }
    }
    st.entity_refs = refs.len();
    for (who, field, target, lvl) in refs {
        match entity_level.get(target.as_str()) {
            None => issues.push(Issue::error(
                "entity-ref",
                format!("{who}: field {field:?} references missing entity {target:?}"),
            )),
            Some(actual) => {
                if let Some(lvl) = lvl {
                    if !level_iids.contains(lvl.as_str()) || *actual != lvl {
                        issues.push(Issue::error("entity-ref-level", format!("{who}: field {field:?} names level {lvl:?} but target lives in {actual:?}")));
                    }
                }
            }
        }
    }
    overlap_check(&levels, &mut issues);
    let errors = error_count(&issues);
    Analysis {
        ok: errors == 0,
        errors,
        stats: st,
        issues,
    }
}

/// Sweep over levels sorted by worldX; report every pair whose rectangles overlap.
fn overlap_check(levels: &[(&LevelJ, Option<&str>)], issues: &mut Vec<Issue>) {
    let mut rects: Vec<&LevelJ> = levels
        .iter()
        .filter(|(_, lay)| matches!(lay.unwrap_or("Free"), "Free" | "GridVania"))
        .map(|(l, _)| *l)
        .collect();
    rects.sort_by_key(|l| (l.world_x, l.world_y));
    let mut active: Vec<&LevelJ> = Vec::new();
    for l in rects {
        active.retain(|a| a.world_x + a.px_wid > l.world_x);
        for a in &active {
            if a.world_y < l.world_y + l.px_hei && l.world_y < a.world_y + a.px_hei {
                issues.push(Issue::error(
                    "level-overlap",
                    format!(
                        "levels {:?} and {:?} overlap in world space",
                        a.identifier, l.identifier
                    ),
                ));
            }
        }
        active.push(l);
    }
}

/// Convert one level (by identifier, or the first) to the neutral format. IntGrid layers
/// become grids; entity layers become entities numbered 1.. in file order; field values are
/// copied as JSON. Tile-only layers are skipped.
pub fn to_level(p: &Project, name: Option<&str>) -> Result<Level> {
    let levels = all_levels(p);
    let (l, _) = match name {
        Some(n) => levels
            .iter()
            .find(|(l, _)| l.identifier == n)
            .ok_or_else(|| LvxError::Invalid(format!("no level named {n:?}")))?,
        None => levels
            .first()
            .ok_or_else(|| LvxError::Invalid("project has no levels".into()))?,
    };
    let insts = l
        .layer_instances
        .as_ref()
        .ok_or_else(|| LvxError::Invalid("level has no layerInstances".into()))?;
    let grid = insts
        .iter()
        .map(|li| li.grid_size)
        .find(|&g| g > 0)
        .unwrap_or(16);
    let (w, h) = (l.px_wid / grid, l.px_hei / grid);
    let mut layers = Vec::new();
    let mut next_id = 1;
    // LDtk stores layers top-most first; the neutral format lists them bottom-most first.
    for li in insts.iter().rev() {
        match li.kind.as_str() {
            "IntGrid" => {
                if li.grid_size != grid || li.c_wid != w || li.c_hei != h {
                    return Err(LvxError::Invalid(format!(
                        "layer {:?} grid differs from the level grid",
                        li.identifier
                    )));
                }
                let cells = li
                    .int_grid_csv
                    .iter()
                    .map(|&v| {
                        u32::try_from(v)
                            .map_err(|_| LvxError::Invalid(format!("negative IntGrid value {v}")))
                    })
                    .collect::<Result<Vec<u32>>>()?;
                layers.push(Layer::Grid {
                    name: li.identifier.clone(),
                    cells,
                });
            }
            "Entities" => {
                let mut entities = Vec::new();
                for e in &li.entity_instances {
                    let props = e
                        .field_instances
                        .iter()
                        .filter(|f| !f.value.is_null())
                        .map(|f| (f.identifier.clone(), f.value.clone()))
                        .collect();
                    entities.push(Entity {
                        id: next_id,
                        kind: e.identifier.clone(),
                        x: e.px[0] as f64,
                        y: e.px[1] as f64,
                        w: e.width as f64,
                        h: e.height as f64,
                        props,
                    });
                    next_id += 1;
                }
                layers.push(Layer::Entities {
                    name: li.identifier.clone(),
                    entities,
                });
            }
            _ => {}
        }
    }
    Ok(Level::new(
        &l.identifier,
        grid as u32,
        w as u32,
        h as u32,
        layers,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(extra_entity_fields: &str, level2_x: i64) -> Project {
        let text = format!(
            r#"{{"jsonVersion":"1.5.3","worldLayout":"Free",
            "defs":{{"layers":[{{"identifier":"Walls","uid":1,"type":"IntGrid","gridSize":8,"intGridValues":[{{"value":1}}]}},
                              {{"identifier":"Things","uid":2,"type":"Entities","gridSize":8}}],
                     "entities":[{{"identifier":"Door","uid":10,"fieldDefs":[{{"identifier":"target","uid":100,"__type":"EntityRef","canBeNull":false}}]}}]}},
            "levels":[
              {{"identifier":"A","iid":"lvA","worldX":0,"worldY":0,"pxWid":16,"pxHei":16,"layerInstances":[
                {{"__identifier":"Things","__type":"Entities","__cWid":2,"__cHei":2,"__gridSize":8,"layerDefUid":2,"entityInstances":[
                  {{"__identifier":"Door","iid":"d1","defUid":10,"px":[0,0],"width":8,"height":8,"fieldInstances":[{extra_entity_fields}]}}]}},
                {{"__identifier":"Walls","__type":"IntGrid","__cWid":2,"__cHei":2,"__gridSize":8,"layerDefUid":1,"intGridCsv":[1,0,0,1]}}]}},
              {{"identifier":"B","iid":"lvB","worldX":{level2_x},"worldY":0,"pxWid":16,"pxHei":16,"layerInstances":[]}}]}}"#
        );
        parse(&text).unwrap()
    }

    #[test]
    fn valid_project_passes_and_converts() {
        let p = project(
            r#"{"__identifier":"target","__type":"EntityRef","__value":{"entityIid":"d1","levelIid":"lvA"},"defUid":100}"#,
            16,
        );
        let a = analyze(&p);
        assert!(a.ok, "{:?}", a.issues);
        let lvl = to_level(&p, Some("A")).unwrap();
        assert_eq!(lvl.width, 2);
        assert_eq!(lvl.layers.len(), 2);
        assert!(matches!(&lvl.layers[0], Layer::Grid { cells, .. } if cells == &vec![1, 0, 0, 1]));
    }

    #[test]
    fn detects_dangling_ref_null_required_and_overlap() {
        let p = project(
            r#"{"__identifier":"target","__type":"EntityRef","__value":{"entityIid":"nope"},"defUid":100}"#,
            8,
        );
        let a = analyze(&p);
        let codes: Vec<_> = a.issues.iter().map(|i| i.code).collect();
        assert!(codes.contains(&"entity-ref"));
        assert!(codes.contains(&"level-overlap"));
        let p = project(
            r#"{"__identifier":"target","__type":"EntityRef","__value":null,"defUid":100}"#,
            16,
        );
        assert!(analyze(&p)
            .issues
            .iter()
            .any(|i| i.code == "required-field"));
        let p = project("", 16);
        assert!(analyze(&p).issues.iter().any(|i| i.code == "missing-field"));
    }
}
