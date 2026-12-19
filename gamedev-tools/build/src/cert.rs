//! `ship-cert`: platform certification-style checklist checker.
//!
//! Rules are declared generically in TOML and evaluated against a game
//! config (JSON or TOML): required fields, icon sizes (read from PNG
//! headers when paths are given), numeric limits, enumerations, required
//! localized system strings, boolean flags and length limits.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::{json_get, png_dimensions, read_bytes, read_string, GdtError, Result};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    #[default]
    Error,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Check {
    /// Every listed dotted path must exist and be non-null / non-empty.
    RequiredFields { fields: Vec<String> },
    /// The array at `field` must cover every `WxH` size in `sizes`.
    IconSizes { field: String, sizes: Vec<String> },
    /// Numeric value at `field` must be <= `max`.
    MaxValue { field: String, max: f64 },
    /// Numeric value at `field` must be >= `min`.
    MinValue { field: String, min: f64 },
    /// Value at `field` must be one of `values`.
    OneOf {
        field: String,
        values: Vec<toml::Value>,
    },
    /// Value at `field` must be boolean `true`.
    BoolTrue { field: String },
    /// For every locale listed at `locales_field`, `field.<locale>.<key>`
    /// must be a non-empty string.
    RequiredStrings {
        field: String,
        locales_field: String,
        keys: Vec<String>,
    },
    /// String at `field` must be at most `max` characters.
    MaxLength { field: String, max: usize },
    /// Sum of `item_field` over the array at `field` must be <= `max`.
    SumMax {
        field: String,
        item_field: String,
        max: f64,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rule {
    pub id: String,
    #[serde(default)]
    pub severity: Severity,
    #[serde(default)]
    pub description: String,
    #[serde(flatten)]
    pub check: Check,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuleSet {
    #[serde(default)]
    pub platform: String,
    #[serde(rename = "rule")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub passed: bool,
    pub description: String,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CertReport {
    pub platform: String,
    pub findings: Vec<Finding>,
    pub errors: usize,
    pub warnings: usize,
    pub passed: bool,
}

/// Loads a game config from JSON or TOML (by extension).
pub fn load_config(path: &Path) -> Result<Value> {
    let text = read_string(path)?;
    if path.extension().is_some_and(|e| e == "toml") {
        let t: toml::Value = toml::from_str(&text).map_err(|e| GdtError::parse(path, e))?;
        serde_json::to_value(t).map_err(|e| GdtError::parse(path, e))
    } else {
        serde_json::from_str(&text).map_err(|e| GdtError::parse(path, e))
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Determines an icon entry's size: explicit `width`/`height`, a `size`
/// string, or the PNG header of `path` (relative to `base`).
fn icon_size(entry: &Value, base: &Path, msgs: &mut Vec<String>) -> Option<(u32, u32)> {
    if let Some(p) = entry.get("path").and_then(Value::as_str) {
        let full = base.join(p);
        return match read_bytes(&full) {
            Ok(bytes) => {
                let d = png_dimensions(&bytes);
                if d.is_none() {
                    msgs.push(format!("icon '{p}' is not a valid PNG"));
                }
                d
            }
            Err(_) => {
                msgs.push(format!("icon '{p}' not found"));
                None
            }
        };
    }
    if let Some(s) = entry.get("size").and_then(Value::as_str) {
        return parse_size(s);
    }
    let w = entry.get("width")?.as_u64()?;
    let h = entry.get("height")?.as_u64()?;
    Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

/// Evaluates one check, returning failure messages (empty = pass).
pub fn evaluate(check: &Check, cfg: &Value, base: &Path) -> Vec<String> {
    let mut msgs = Vec::new();
    let num = |field: &str, msgs: &mut Vec<String>| -> Option<f64> {
        match json_get(cfg, field) {
            None => {
                msgs.push(format!("missing field '{field}'"));
                None
            }
            Some(v) => {
                let n = v.as_f64();
                if n.is_none() {
                    msgs.push(format!("field '{field}' is not a number"));
                }
                n
            }
        }
    };
    match check {
        Check::RequiredFields { fields } => {
            for f in fields {
                match json_get(cfg, f) {
                    None => msgs.push(format!("missing field '{f}'")),
                    Some(v) if is_empty(v) => msgs.push(format!("field '{f}' is empty")),
                    _ => {}
                }
            }
        }
        Check::IconSizes { field, sizes } => match json_get(cfg, field).and_then(Value::as_array) {
            None => msgs.push(format!("'{field}' is not an array of icons")),
            Some(entries) => {
                let mut have = Vec::new();
                for e in entries {
                    if let Some(d) = icon_size(e, base, &mut msgs) {
                        have.push(d);
                    }
                }
                for s in sizes {
                    match parse_size(s) {
                        None => msgs.push(format!("rule has bad size '{s}'")),
                        Some(d) if !have.contains(&d) => {
                            msgs.push(format!("no icon of size {}x{}", d.0, d.1))
                        }
                        _ => {}
                    }
                }
            }
        },
        Check::MaxValue { field, max } => {
            if let Some(n) = num(field, &mut msgs) {
                if n > *max {
                    msgs.push(format!("'{field}' = {n} exceeds limit {max}"));
                }
            }
        }
        Check::MinValue { field, min } => {
            if let Some(n) = num(field, &mut msgs) {
                if n < *min {
                    msgs.push(format!("'{field}' = {n} is below minimum {min}"));
                }
            }
        }
        Check::OneOf { field, values } => match json_get(cfg, field) {
            None => msgs.push(format!("missing field '{field}'")),
            Some(v) => {
                let allowed: Vec<Value> = values
                    .iter()
                    .filter_map(|t| serde_json::to_value(t).ok())
                    .collect();
                if !allowed.iter().any(|a| values_equal(a, v)) {
                    let list: Vec<String> = allowed.iter().map(Value::to_string).collect();
                    msgs.push(format!(
                        "'{field}' = {v} is not one of [{}]",
                        list.join(", ")
                    ));
                }
            }
        },
        Check::BoolTrue { field } => match json_get(cfg, field) {
            Some(Value::Bool(true)) => {}
            Some(v) => msgs.push(format!("'{field}' must be true, found {v}")),
            None => msgs.push(format!("missing field '{field}'")),
        },
        Check::RequiredStrings {
            field,
            locales_field,
            keys,
        } => {
            let locales: Vec<String> = json_get(cfg, locales_field)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if locales.is_empty() {
                msgs.push(format!("no locales listed at '{locales_field}'"));
            }
            for loc in &locales {
                for k in keys {
                    let path = format!("{field}.{loc}.{k}");
                    match json_get(cfg, &path).and_then(Value::as_str) {
                        Some(s) if !s.trim().is_empty() => {}
                        _ => msgs.push(format!("missing system string '{k}' for locale '{loc}'")),
                    }
                }
            }
        }
        Check::MaxLength { field, max } => match json_get(cfg, field).and_then(Value::as_str) {
            None => msgs.push(format!("missing string field '{field}'")),
            Some(s) => {
                let n = s.chars().count();
                if n > *max {
                    msgs.push(format!("'{field}' has {n} chars, limit {max}"));
                }
            }
        },
        Check::SumMax {
            field,
            item_field,
            max,
        } => match json_get(cfg, field).and_then(Value::as_array) {
            None => msgs.push(format!("'{field}' is not an array")),
            Some(items) => {
                let total: f64 = items
                    .iter()
                    .filter_map(|i| json_get(i, item_field).and_then(Value::as_f64))
                    .sum();
                if total > *max {
                    msgs.push(format!(
                        "sum of '{field}[].{item_field}' = {total} exceeds limit {max}"
                    ));
                }
            }
        },
    }
    msgs
}

/// Runs a rule set against a config. `strict` makes warnings fail too.
pub fn check(rules: &RuleSet, cfg: &Value, base: &Path, strict: bool) -> CertReport {
    let mut findings = Vec::new();
    let (mut errors, mut warnings) = (0, 0);
    for r in &rules.rules {
        let messages = evaluate(&r.check, cfg, base);
        let passed = messages.is_empty();
        if !passed {
            match r.severity {
                Severity::Error => errors += 1,
                Severity::Warning => warnings += 1,
            }
        }
        findings.push(Finding {
            id: r.id.clone(),
            severity: r.severity,
            passed,
            description: r.description.clone(),
            messages,
        });
    }
    CertReport {
        platform: rules.platform.clone(),
        findings,
        errors,
        warnings,
        passed: errors == 0 && (!strict || warnings == 0),
    }
}

/// Text rendering of a report.
pub fn render(rep: &CertReport) -> String {
    let mut s = format!("certification checklist: {}\n", rep.platform);
    for f in &rep.findings {
        let tag = match (f.passed, f.severity) {
            (true, _) => "PASS",
            (false, Severity::Error) => "FAIL",
            (false, Severity::Warning) => "WARN",
        };
        s.push_str(&format!("[{tag}] {} {}\n", f.id, f.description));
        for m in &f.messages {
            s.push_str(&format!("       - {m}\n"));
        }
    }
    s.push_str(&format!(
        "{} error(s), {} warning(s): {}\n",
        rep.errors,
        rep.warnings,
        if rep.passed { "PASSED" } else { "FAILED" }
    ));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(src: &str) -> RuleSet {
        toml::from_str(src).unwrap()
    }

    #[test]
    fn parses_and_checks_rules() {
        let rs = rules(
            r#"
platform = "test"
[[rule]]
id = "A"
kind = "required_fields"
fields = ["rating.pegi", "title"]
[[rule]]
id = "B"
kind = "max_value"
field = "save.max_bytes"
max = 1000
[[rule]]
id = "C"
kind = "one_of"
field = "rating.pegi"
values = [3, 7, 12, 16, 18]
[[rule]]
id = "D"
kind = "bool_true"
severity = "warning"
field = "lifecycle.suspend"
"#,
        );
        let ok = json!({"title": "G", "rating": {"pegi": 12}, "save": {"max_bytes": 900}, "lifecycle": {"suspend": true}});
        let rep = check(&rs, &ok, Path::new("."), false);
        assert!(rep.passed, "{}", render(&rep));
        let bad = json!({"title": "", "rating": {"pegi": 13}, "save": {"max_bytes": 9000}, "lifecycle": {"suspend": false}});
        let rep = check(&rs, &bad, Path::new("."), false);
        assert_eq!(rep.errors, 3);
        assert_eq!(rep.warnings, 1);
        assert!(!rep.passed);
    }

    #[test]
    fn strings_icons_and_sums() {
        let cfg = json!({
            "locales": ["en", "fr"],
            "strings": {"en": {"SAVE": "Saving"}, "fr": {"SAVE": ""}},
            "icons": [{"size": "512x512"}, {"width": 64, "height": 64}],
            "slots": [{"bytes": 10}, {"bytes": 20}]
        });
        let base = Path::new(".");
        let m = evaluate(
            &Check::RequiredStrings {
                field: "strings".into(),
                locales_field: "locales".into(),
                keys: vec!["SAVE".into()],
            },
            &cfg,
            base,
        );
        assert_eq!(m.len(), 1);
        assert!(m[0].contains("fr"));
        let m = evaluate(
            &Check::IconSizes {
                field: "icons".into(),
                sizes: vec!["512x512".into(), "64x64".into(), "256x256".into()],
            },
            &cfg,
            base,
        );
        assert_eq!(m, vec!["no icon of size 256x256".to_string()]);
        let m = evaluate(
            &Check::SumMax {
                field: "slots".into(),
                item_field: "bytes".into(),
                max: 25.0,
            },
            &cfg,
            base,
        );
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn strict_mode_fails_on_warnings() {
        let rs = rules("[[rule]]\nid='W'\nseverity='warning'\nkind='bool_true'\nfield='x'\n");
        let cfg = json!({"x": false});
        assert!(check(&rs, &cfg, Path::new("."), false).passed);
        assert!(!check(&rs, &cfg, Path::new("."), true).passed);
    }
}
