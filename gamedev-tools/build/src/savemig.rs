//! `ship-save-migrate`: save-file schema migrator.
//!
//! Chained, versioned migrations declared in TOML (rename / move / default /
//! set / delete / transform) are applied to a JSON save. The result is
//! diffed against the input (leaf-path diff) and validated against the
//! target schema.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::common::{json_get, json_remove, json_set, json_type, GdtError, Result};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Rename/move a field (any path to any path).
    Rename {
        from: String,
        to: String,
    },
    Move {
        from: String,
        to: String,
    },
    /// Set a value only if the path is absent.
    Default {
        path: String,
        value: toml::Value,
    },
    /// Unconditionally set a value.
    Set {
        path: String,
        value: toml::Value,
    },
    Delete {
        path: String,
    },
    /// Apply a named transform function to a value.
    Transform {
        path: String,
        func: String,
        #[serde(default)]
        arg: Option<toml::Value>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Migration {
    pub from: u64,
    pub to: u64,
    #[serde(default)]
    pub note: String,
    #[serde(default, rename = "op")]
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FieldSpec {
    pub path: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default = "yes")]
    pub required: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(default)]
    pub allowed: Vec<toml::Value>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Schema {
    #[serde(default, rename = "field")]
    pub fields: Vec<FieldSpec>,
    /// Paths that must not exist in the target version.
    #[serde(default)]
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MigrationSet {
    #[serde(default = "default_version_field")]
    pub version_field: String,
    pub target_version: u64,
    #[serde(default, rename = "migration")]
    pub migrations: Vec<Migration>,
    #[serde(default)]
    pub schema: Schema,
}

fn default_version_field() -> String {
    "version".into()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiffEntry {
    pub path: String,
    pub kind: String,
    pub old: Option<Value>,
    pub new: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationReport {
    pub from_version: Option<u64>,
    pub to_version: Option<u64>,
    pub steps: Vec<String>,
    pub warnings: Vec<String>,
    pub diff: Vec<DiffEntry>,
    pub errors: Vec<String>,
    pub passed: bool,
    #[serde(skip)]
    pub output: Value,
}

fn tv(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn num(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9.0e15 {
        Value::from(f as i64)
    } else {
        Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

/// Applies a named transform to a value.
pub fn transform(v: &Value, func: &str, arg: Option<&toml::Value>) -> Result<Value> {
    let arg_f = || {
        arg.and_then(|a| a.as_float().or_else(|| a.as_integer().map(|i| i as f64)))
            .ok_or_else(|| GdtError::Invalid(format!("transform '{func}' needs a numeric arg")))
    };
    let need_num = || {
        v.as_f64().ok_or_else(|| {
            GdtError::Invalid(format!("transform '{func}' expects a number, got {v}"))
        })
    };
    Ok(match func {
        "scale" => num(need_num()? * arg_f()?),
        "offset" => num(need_num()? + arg_f()?),
        "to_int" => match v {
            Value::String(s) => Value::from(
                s.trim()
                    .parse::<f64>()
                    .map_err(|_| GdtError::Invalid(format!("cannot convert '{s}' to int")))?
                    .round() as i64,
            ),
            _ => Value::from(need_num()?.round() as i64),
        },
        "to_string" => match v {
            Value::String(s) => Value::String(s.clone()),
            other => Value::String(other.to_string()),
        },
        "lowercase" => Value::String(v.as_str().unwrap_or_default().to_lowercase()),
        "uppercase" => Value::String(v.as_str().unwrap_or_default().to_uppercase()),
        "wrap_array" => match v {
            Value::Array(_) => v.clone(),
            other => Value::Array(vec![other.clone()]),
        },
        "clamp" => {
            let bounds = arg
                .and_then(toml::Value::as_array)
                .filter(|a| a.len() == 2)
                .ok_or_else(|| GdtError::Invalid("clamp needs arg = [min, max]".into()))?;
            let f = |t: &toml::Value| t.as_float().or_else(|| t.as_integer().map(|i| i as f64));
            let (lo, hi) = (
                f(&bounds[0]).unwrap_or(f64::MIN),
                f(&bounds[1]).unwrap_or(f64::MAX),
            );
            num(need_num()?.clamp(lo, hi))
        }
        "map" => {
            let table = arg
                .and_then(toml::Value::as_table)
                .ok_or_else(|| GdtError::Invalid("map needs arg = { from = to, .. }".into()))?;
            let key = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            table.get(&key).map(tv).unwrap_or_else(|| v.clone())
        }
        other => return Err(GdtError::Invalid(format!("unknown transform '{other}'"))),
    })
}

/// Applies one operation; returns an optional warning.
pub fn apply_op(save: &mut Value, op: &Op) -> Result<Option<String>> {
    match op {
        Op::Rename { from, to } | Op::Move { from, to } => match json_remove(save, from) {
            Some(v) => {
                json_set(save, to, v)?;
                Ok(None)
            }
            None => Ok(Some(format!(
                "move {from} -> {to}: source missing, skipped"
            ))),
        },
        Op::Default { path, value } => {
            if json_get(save, path).is_none() {
                json_set(save, path, tv(value))?;
            }
            Ok(None)
        }
        Op::Set { path, value } => {
            json_set(save, path, tv(value))?;
            Ok(None)
        }
        Op::Delete { path } => Ok(json_remove(save, path)
            .is_none()
            .then(|| format!("delete {path}: not present"))),
        Op::Transform { path, func, arg } => match json_get(save, path).cloned() {
            Some(v) => {
                let nv = transform(&v, func, arg.as_ref())?;
                json_set(save, path, nv)?;
                Ok(None)
            }
            None => Ok(Some(format!(
                "transform {func} on {path}: missing, skipped"
            ))),
        },
    }
}

/// Flattens a JSON tree to leaf paths.
pub fn flatten(v: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    let join = |k: &str| {
        if prefix.is_empty() {
            k.to_string()
        } else {
            format!("{prefix}.{k}")
        }
    };
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, c) in m {
                flatten(c, &join(k), out);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for (i, c) in a.iter().enumerate() {
                flatten(c, &join(&i.to_string()), out);
            }
        }
        _ => {
            out.insert(prefix.to_string(), v.clone());
        }
    }
}

/// Leaf-path diff between two JSON documents.
pub fn diff(old: &Value, new: &Value) -> Vec<DiffEntry> {
    let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
    flatten(old, "", &mut a);
    flatten(new, "", &mut b);
    let mut out = Vec::new();
    for (k, v) in &a {
        match b.get(k) {
            None => out.push(DiffEntry {
                path: k.clone(),
                kind: "removed".into(),
                old: Some(v.clone()),
                new: None,
            }),
            Some(nv) if nv != v => out.push(DiffEntry {
                path: k.clone(),
                kind: "changed".into(),
                old: Some(v.clone()),
                new: Some(nv.clone()),
            }),
            _ => {}
        }
    }
    for (k, v) in &b {
        if !a.contains_key(k) {
            out.push(DiffEntry {
                path: k.clone(),
                kind: "added".into(),
                old: None,
                new: Some(v.clone()),
            });
        }
    }
    out.sort_by(|x, y| x.path.cmp(&y.path));
    out
}

/// Validates a document against the schema.
pub fn validate(save: &Value, schema: &Schema) -> Vec<String> {
    let mut errs = Vec::new();
    for f in &schema.fields {
        let Some(v) = json_get(save, &f.path) else {
            if f.required {
                errs.push(format!("missing required field '{}'", f.path));
            }
            continue;
        };
        let actual = json_type(v);
        let ok = actual == f.ty || (f.ty == "number" && actual == "integer");
        if !ok {
            errs.push(format!("'{}' should be {}, found {}", f.path, f.ty, actual));
            continue;
        }
        if let Some(n) = v.as_f64() {
            if f.min.is_some_and(|m| n < m) || f.max.is_some_and(|m| n > m) {
                errs.push(format!(
                    "'{}' = {n} outside [{}, {}]",
                    f.path,
                    f.min.map_or("-inf".into(), |m| m.to_string()),
                    f.max.map_or("inf".into(), |m| m.to_string())
                ));
            }
        }
        if !f.allowed.is_empty() && !f.allowed.iter().map(tv).any(|a| &a == v) {
            errs.push(format!("'{}' = {v} is not an allowed value", f.path));
        }
    }
    for p in &schema.forbidden {
        if json_get(save, p).is_some() {
            errs.push(format!("field '{p}' must not exist in target version"));
        }
    }
    errs
}

/// Runs the full migration chain on `save`.
pub fn migrate(set: &MigrationSet, save: &Value) -> Result<MigrationReport> {
    let mut doc = save.clone();
    let mut steps = Vec::new();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let from_version = json_get(&doc, &set.version_field).and_then(Value::as_u64);
    let mut cur = from_version;
    match cur {
        None => errors.push(format!(
            "save has no integer version field '{}'",
            set.version_field
        )),
        Some(v) if v > set.target_version => errors.push(format!(
            "save version {v} is newer than target {}",
            set.target_version
        )),
        Some(_) => {
            let mut guard = 0;
            while let Some(v) = cur {
                if v == set.target_version {
                    break;
                }
                guard += 1;
                let Some(m) = set.migrations.iter().find(|m| m.from == v) else {
                    errors.push(format!(
                        "no migration from version {v} toward {}",
                        set.target_version
                    ));
                    break;
                };
                if m.to <= m.from || guard > set.migrations.len() + 1 {
                    errors.push(format!("migration {} -> {} does not advance", m.from, m.to));
                    break;
                }
                for op in &m.ops {
                    if let Some(w) = apply_op(&mut doc, op)? {
                        warnings.push(format!("v{}->v{}: {w}", m.from, m.to));
                    }
                }
                json_set(&mut doc, &set.version_field, Value::from(m.to))?;
                steps.push(if m.note.is_empty() {
                    format!("v{} -> v{} ({} ops)", m.from, m.to, m.ops.len())
                } else {
                    format!("v{} -> v{} ({} ops): {}", m.from, m.to, m.ops.len(), m.note)
                });
                cur = Some(m.to);
            }
        }
    }
    if errors.is_empty() {
        errors.extend(validate(&doc, &set.schema));
    }
    let d = diff(save, &doc);
    Ok(MigrationReport {
        from_version,
        to_version: json_get(&doc, &set.version_field).and_then(Value::as_u64),
        steps,
        warnings,
        diff: d,
        passed: errors.is_empty(),
        errors,
        output: doc,
    })
}

/// Text rendering of a report (with the diff when `show_diff`).
pub fn render(rep: &MigrationReport, show_diff: bool) -> String {
    let fmtv = |v: &Option<u64>| v.map_or("?".into(), |x| x.to_string());
    let mut s = format!(
        "save migration: v{} -> v{}\n",
        fmtv(&rep.from_version),
        fmtv(&rep.to_version)
    );
    for st in &rep.steps {
        s.push_str(&format!("  step {st}\n"));
    }
    for w in &rep.warnings {
        s.push_str(&format!("  warning: {w}\n"));
    }
    if show_diff {
        for d in &rep.diff {
            let o = d.old.as_ref().map_or("-".into(), Value::to_string);
            let n = d.new.as_ref().map_or("-".into(), Value::to_string);
            let sign = match d.kind.as_str() {
                "added" => "+",
                "removed" => "-",
                _ => "~",
            };
            s.push_str(&format!("  {sign} {}: {o} -> {n}\n", d.path));
        }
    }
    for e in &rep.errors {
        s.push_str(&format!("  error: {e}\n"));
    }
    s.push_str(if rep.passed { "PASSED\n" } else { "FAILED\n" });
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RULES: &str = r#"
target_version = 3
[[migration]]
from = 1
to = 2
op = [
  { op = "rename", from = "player.hp", to = "player.health" },
  { op = "move", from = "gold", to = "inventory.gold" },
  { op = "default", path = "settings.difficulty", value = "normal" },
]
[[migration]]
from = 2
to = 3
op = [
  { op = "transform", path = "player.health", func = "scale", arg = 10 },
  { op = "transform", path = "settings.difficulty", func = "map", arg = { normal = 1, hard = 2 } },
  { op = "delete", path = "debug" },
]
[schema]
forbidden = ["debug"]
[[schema.field]]
path = "player.health"
type = "integer"
min = 0
max = 1000
[[schema.field]]
path = "settings.difficulty"
type = "integer"
"#;

    #[test]
    fn chain_v1_to_v3() {
        let set: MigrationSet = toml::from_str(RULES).unwrap();
        let save = json!({"version": 1, "player": {"hp": 7}, "gold": 50, "debug": true});
        let rep = migrate(&set, &save).unwrap();
        assert!(rep.passed, "{}", render(&rep, true));
        assert_eq!(rep.steps.len(), 2);
        assert_eq!(
            rep.output,
            json!({"version": 3, "player": {"health": 70}, "inventory": {"gold": 50}, "settings": {"difficulty": 1}})
        );
        assert!(rep
            .diff
            .iter()
            .any(|d| d.path == "player.hp" && d.kind == "removed"));
    }

    #[test]
    fn validation_and_missing_path_fail() {
        let set: MigrationSet = toml::from_str(RULES).unwrap();
        let rep = migrate(&set, &json!({"version": 0})).unwrap();
        assert!(!rep.passed);
        assert!(rep.errors[0].contains("no migration from version 0"));
        let rep = migrate(&set, &json!({"version": 2, "player": {"health": 500}})).unwrap();
        assert!(!rep.passed);
        assert!(rep.errors.iter().any(|e| e.contains("outside")));
    }

    #[test]
    fn transforms() {
        assert_eq!(transform(&json!("42"), "to_int", None).unwrap(), json!(42));
        let clamp = toml::Value::Array(vec![toml::Value::Integer(0), toml::Value::Integer(5)]);
        assert_eq!(
            transform(&json!(9), "clamp", Some(&clamp)).unwrap(),
            json!(5)
        );
        assert_eq!(
            transform(&json!(1), "wrap_array", None).unwrap(),
            json!([1])
        );
        assert!(transform(&json!(1), "bogus", None).is_err());
    }
}
