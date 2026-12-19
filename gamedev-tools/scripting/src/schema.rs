//! Compact TOML schema format for gameplay data tables and a validator that
//! checks types, ranges, enums, required fields, unique keys and
//! cross-table references across a whole data directory.

use crate::diag::{json_array_element_positions, line_col, suggest, Diagnostic};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SchemaError {
    #[error("{0}")]
    Toml(String),
    #[error("{file}: {msg}")]
    Invalid { file: String, msg: String },
    #[error("cannot read {0}: {1}")]
    Io(String, std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Int,
    Float,
    Bool,
    Enum,
    Ref,
    Loc,
    List,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default)]
    pub required: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(default)]
    pub values: Vec<String>,
    pub table: Option<String>,
    pub item: Option<FieldType>,
    pub max_len: Option<usize>,
    pub default: Option<toml::Value>,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TableSpec {
    pub key: String,
    pub file: Option<String>,
    #[serde(default)]
    pub allow_unknown: bool,
    pub fields: BTreeMap<String, FieldSpec>,
}

impl TableSpec {
    pub fn file_name(&self, table: &str) -> String {
        self.file.clone().unwrap_or_else(|| format!("{table}.json"))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub tables: BTreeMap<String, TableSpec>,
}

impl Schema {
    /// Parse a schema and check its internal consistency.
    pub fn parse(file: &str, src: &str) -> Result<Schema, SchemaError> {
        let s: Schema = toml::from_str(src).map_err(|e| {
            let (l, c) = e.span().map(|sp| line_col(src, sp.start)).unwrap_or((1, 1));
            SchemaError::Toml(format!("{file}:{l}:{c}: {}", e.message()))
        })?;
        let bad = |msg: String| SchemaError::Invalid {
            file: file.into(),
            msg,
        };
        for (tname, t) in &s.tables {
            let key = t.fields.get(&t.key).ok_or_else(|| {
                bad(format!(
                    "table '{tname}': key field '{}' is not declared",
                    t.key
                ))
            })?;
            if !matches!(key.ty, FieldType::String | FieldType::Int) {
                return Err(bad(format!("table '{tname}': key must be string or int")));
            }
            for (fname, f) in &t.fields {
                let ctx = format!("{tname}.{fname}");
                let elem = if f.ty == FieldType::List {
                    match f.item {
                        Some(FieldType::List) | None => {
                            return Err(bad(format!("{ctx}: list needs a scalar 'item' type")))
                        }
                        Some(i) => i,
                    }
                } else {
                    f.ty
                };
                if elem == FieldType::Enum && f.values.is_empty() {
                    return Err(bad(format!("{ctx}: enum needs 'values'")));
                }
                if elem == FieldType::Ref {
                    match &f.table {
                        Some(r) if s.tables.contains_key(r) => {}
                        Some(r) => return Err(bad(format!("{ctx}: ref to unknown table '{r}'"))),
                        None => return Err(bad(format!("{ctx}: ref needs 'table'"))),
                    }
                }
                if let (Some(a), Some(b)) = (f.min, f.max) {
                    if a > b {
                        return Err(bad(format!("{ctx}: min > max")));
                    }
                }
            }
        }
        Ok(s)
    }

    pub fn load(path: &Path) -> Result<Schema, SchemaError> {
        let src = std::fs::read_to_string(path)
            .map_err(|e| SchemaError::Io(path.display().to_string(), e))?;
        Schema::parse(&path.display().to_string(), &src)
    }
}

/// Check one scalar against a field's element type. Returns an error text.
pub fn check_scalar(ty: FieldType, f: &FieldSpec, v: &Json) -> Option<String> {
    match ty {
        FieldType::String | FieldType::Loc | FieldType::Ref => match v {
            Json::String(s) => {
                if let Some(m) = f.max_len {
                    if s.chars().count() > m && f.ty == FieldType::String {
                        return Some(format!("string longer than {m} characters"));
                    }
                }
                if ty == FieldType::Loc && !is_loc_key(s) {
                    return Some(format!(
                        "'{s}' is not a localization key (a-z, 0-9, '_', '.')"
                    ));
                }
                None
            }
            Json::Number(_) if ty == FieldType::Ref => None,
            other => Some(format!(
                "expected {}, got {}",
                type_label(ty),
                json_type(other)
            )),
        },
        FieldType::Int | FieldType::Float => {
            let Some(n) = v.as_f64() else {
                return Some(format!("expected {}, got {}", type_label(ty), json_type(v)));
            };
            if ty == FieldType::Int && n.fract() != 0.0 {
                return Some(format!("expected int, got {n}"));
            }
            if let Some(min) = f.min {
                if n < min {
                    return Some(format!("{n} is below minimum {min}"));
                }
            }
            if let Some(max) = f.max {
                if n > max {
                    return Some(format!("{n} is above maximum {max}"));
                }
            }
            None
        }
        FieldType::Bool => {
            (!v.is_boolean()).then(|| format!("expected bool, got {}", json_type(v)))
        }
        FieldType::Enum => match v.as_str() {
            Some(s) if f.values.iter().any(|x| x == s) => None,
            Some(s) => {
                let hint = suggest(s, f.values.iter().map(String::as_str))
                    .map(|h| format!(" (did you mean '{h}'?)"))
                    .unwrap_or_default();
                Some(format!("'{s}' is not one of {:?}{hint}", f.values))
            }
            None => Some(format!("expected enum string, got {}", json_type(v))),
        },
        FieldType::List => Some("nested lists are not supported".into()),
    }
}

pub fn is_loc_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

fn type_label(t: FieldType) -> &'static str {
    match t {
        FieldType::String => "string",
        FieldType::Int => "int",
        FieldType::Float => "float",
        FieldType::Bool => "bool",
        FieldType::Enum => "enum",
        FieldType::Ref => "reference",
        FieldType::Loc => "localization key",
        FieldType::List => "list",
    }
}

pub fn json_type(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}

/// Render a key value the same way regardless of JSON number/string.
pub fn key_string(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// One loaded table: records plus their source positions.
#[derive(Debug, Clone)]
pub struct LoadedTable {
    pub file: String,
    pub rows: Vec<Json>,
    pub positions: Vec<(u32, u32)>,
}

/// Load every table of the schema from `dir`. Load problems become
/// diagnostics; missing files yield empty tables.
pub fn load_dir(schema: &Schema, dir: &Path) -> (BTreeMap<String, LoadedTable>, Vec<Diagnostic>) {
    let mut out = BTreeMap::new();
    let mut diags = Vec::new();
    for (tname, t) in &schema.tables {
        let path = dir.join(t.file_name(tname));
        let file = path.display().to_string();
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                diags.push(Diagnostic::error(
                    &file,
                    1,
                    1,
                    "missing-table",
                    format!("cannot read table '{tname}': {e}"),
                ));
                continue;
            }
        };
        match serde_json::from_str::<Json>(&src) {
            Ok(Json::Array(rows)) => {
                let positions = json_array_element_positions(&src);
                out.insert(
                    tname.clone(),
                    LoadedTable {
                        file,
                        rows,
                        positions,
                    },
                );
            }
            Ok(_) => diags.push(Diagnostic::error(
                &file,
                1,
                1,
                "shape",
                "table file must be a JSON array of records",
            )),
            Err(e) => diags.push(Diagnostic::error(
                &file,
                e.line() as u32,
                e.column() as u32,
                "json",
                e.to_string(),
            )),
        }
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        let known: HashSet<String> = schema.tables.iter().map(|(n, t)| t.file_name(n)).collect();
        let mut extra: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".json") && !known.contains(n))
            .collect();
        extra.sort();
        for n in extra {
            diags.push(Diagnostic::warning(
                &dir.join(&n).display().to_string(),
                1,
                1,
                "unknown-table",
                "file is not described by the schema",
            ));
        }
    }
    (out, diags)
}

/// Statistics returned alongside diagnostics.
#[derive(Debug, Default, Serialize)]
pub struct Stats {
    pub tables: usize,
    pub records: usize,
    pub refs_checked: usize,
    pub loc_keys: usize,
}

/// Validate loaded tables against the schema, including cross-table refs
/// and (optionally) localization keys against a string table.
pub fn validate(
    schema: &Schema,
    data: &BTreeMap<String, LoadedTable>,
    loc: Option<&HashSet<String>>,
) -> (Vec<Diagnostic>, Stats) {
    let mut diags = Vec::new();
    let mut stats = Stats::default();
    // Pass 1: collect keys per table, detect duplicates.
    let mut keys: HashMap<&str, HashSet<String>> = HashMap::new();
    for (tname, t) in data {
        let spec = &schema.tables[tname];
        let set = keys.entry(tname.as_str()).or_default();
        let mut first: HashMap<String, usize> = HashMap::new();
        for (i, row) in t.rows.iter().enumerate() {
            if let Some(k) = row.get(&spec.key) {
                let ks = key_string(k);
                if let Some(&j) = first.get(&ks) {
                    let (l, c) = pos(t, i);
                    let (pl, _) = pos(t, j);
                    diags.push(Diagnostic::error(
                        &t.file,
                        l,
                        c,
                        "duplicate-key",
                        format!("{tname}: key '{ks}' already used by record at line {pl}"),
                    ));
                } else {
                    first.insert(ks.clone(), i);
                }
                set.insert(ks);
            }
        }
    }
    // Pass 2: per-record checks.
    for (tname, t) in data {
        let spec = &schema.tables[tname];
        stats.tables += 1;
        for (i, row) in t.rows.iter().enumerate() {
            stats.records += 1;
            let (l, c) = pos(t, i);
            let Json::Object(obj) = row else {
                diags.push(Diagnostic::error(
                    &t.file,
                    l,
                    c,
                    "shape",
                    format!("{tname}[{i}]: record must be an object"),
                ));
                continue;
            };
            let id = obj
                .get(&spec.key)
                .map(key_string)
                .unwrap_or_else(|| format!("#{i}"));
            let mut err = |code: &str, msg: String| {
                diags.push(Diagnostic::error(
                    &t.file,
                    l,
                    c,
                    code,
                    format!("{tname}[{id}]: {msg}"),
                ));
            };
            for (fname, f) in &spec.fields {
                let v = match obj.get(fname) {
                    None | Some(Json::Null) => {
                        if f.required || *fname == spec.key {
                            err("required", format!("missing required field '{fname}'"));
                        }
                        continue;
                    }
                    Some(v) => v,
                };
                let items: Vec<&Json> = if f.ty == FieldType::List {
                    match v {
                        Json::Array(a) => {
                            if let Some(m) = f.max_len {
                                if a.len() > m {
                                    err(
                                        "range",
                                        format!("{fname}: list has {} items, max {m}", a.len()),
                                    );
                                }
                            }
                            a.iter().collect()
                        }
                        other => {
                            err(
                                "type",
                                format!("{fname}: expected list, got {}", json_type(other)),
                            );
                            continue;
                        }
                    }
                } else {
                    vec![v]
                };
                let elem = if f.ty == FieldType::List {
                    f.item.unwrap_or(FieldType::String)
                } else {
                    f.ty
                };
                for item in items {
                    if let Some(m) = check_scalar(elem, f, item) {
                        err("type", format!("{fname}: {m}"));
                        continue;
                    }
                    if elem == FieldType::Ref {
                        stats.refs_checked += 1;
                        let target = f.table.as_deref().unwrap_or("");
                        let ks = key_string(item);
                        if let Some(set) = keys.get(target) {
                            if !set.contains(&ks) {
                                let hint = suggest(&ks, set.iter().map(String::as_str))
                                    .map(|h| format!(" (did you mean '{h}'?)"))
                                    .unwrap_or_default();
                                err(
                                    "dangling-ref",
                                    format!(
                                        "{fname}: '{ks}' does not exist in table '{target}'{hint}"
                                    ),
                                );
                            }
                        }
                    }
                    if elem == FieldType::Loc {
                        stats.loc_keys += 1;
                        if let (Some(loc), Some(s)) = (loc, item.as_str()) {
                            if !loc.contains(s) {
                                err(
                                    "missing-loc",
                                    format!("{fname}: localization key '{s}' has no string"),
                                );
                            }
                        }
                    }
                }
            }
            if !spec.allow_unknown {
                let unknown: Vec<&String> = obj
                    .keys()
                    .filter(|k| !spec.fields.contains_key(*k))
                    .collect();
                for k in unknown {
                    let hint = suggest(k, spec.fields.keys().map(String::as_str))
                        .map(|h| format!(" (did you mean '{h}'?)"))
                        .unwrap_or_default();
                    diags.push(Diagnostic::error(
                        &t.file,
                        l,
                        c,
                        "unknown-field",
                        format!("{tname}[{id}]: unknown field '{k}'{hint}"),
                    ));
                }
            }
        }
    }
    (diags, stats)
}

fn pos(t: &LoadedTable, i: usize) -> (u32, u32) {
    t.positions.get(i).copied().unwrap_or((1, 1))
}

/// Load a localization string table: a JSON object of key → text.
pub fn load_loc(path: &Path) -> Result<HashSet<String>, SchemaError> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| SchemaError::Io(path.display().to_string(), e))?;
    let m: Map<String, Json> = serde_json::from_str(&src).map_err(|e| SchemaError::Invalid {
        file: path.display().to_string(),
        msg: e.to_string(),
    })?;
    Ok(m.keys().cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"
[tables.items]
key = "id"
[tables.items.fields]
id = { type = "string" }
dmg = { type = "int", min = 0, max = 100 }
rarity = { type = "enum", values = ["common", "rare"] }
drops_from = { type = "list", item = "ref", table = "mobs" }
[tables.mobs]
key = "id"
[tables.mobs.fields]
id = { type = "string" }
"#;

    fn table(name: &str, rows: Json) -> (String, LoadedTable) {
        let rows = rows.as_array().unwrap().clone();
        let positions = (0..rows.len() as u32).map(|i| (i + 2, 3)).collect();
        (
            name.into(),
            LoadedTable {
                file: format!("{name}.json"),
                rows,
                positions,
            },
        )
    }

    #[test]
    fn validates_types_ranges_and_refs() {
        let s = Schema::parse("s.toml", SCHEMA).unwrap();
        let data: BTreeMap<_, _> = [
            table(
                "items",
                serde_json::json!([
                    {"id": "sword", "dmg": 10, "rarity": "rare", "drops_from": ["orc"]},
                    {"id": "axe", "dmg": 150, "rarity": "rar", "drops_from": ["ork"]},
                    {"id": "sword", "dmg": 1.5}
                ]),
            ),
            table("mobs", serde_json::json!([{"id": "orc"}])),
        ]
        .into_iter()
        .collect();
        let (d, stats) = validate(&s, &data, None);
        let codes: Vec<&str> = d.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"duplicate-key"));
        assert!(codes.contains(&"dangling-ref"));
        assert_eq!(codes.iter().filter(|c| **c == "type").count(), 3, "{d:#?}");
        assert!(d.iter().any(|x| x.message.contains("did you mean 'rare'")));
        assert_eq!(stats.records, 4);
    }

    #[test]
    fn rejects_inconsistent_schemas() {
        let bad = SCHEMA.replace("table = \"mobs\"", "table = \"monsters\"");
        assert!(Schema::parse("s.toml", &bad).is_err());
        let e = Schema::parse("s.toml", "[tables.x]\nkey = 3").unwrap_err();
        assert!(e.to_string().starts_with("s.toml:2:"), "{e}");
    }
}
