//! `ship-cachekey`: deterministic build-cache keys.
//!
//! A key is the hash of a sorted component table: the content hash of every
//! input file (paths normalized, optional EOL normalization), every tool
//! version and every setting (canonical JSON). Records can be diffed to
//! explain why a key changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::common::{glob_match, hex64, read_bytes, walk_files, Fnv64, GdtError, Result};

/// Bumped whenever the key derivation itself changes.
pub const KEY_FORMAT: &str = "gdt-cachekey/1";

/// A cache manifest (`*.toml`).
#[derive(Debug, Clone, Deserialize)]
pub struct CacheManifest {
    pub name: String,
    /// Input root, relative to the manifest's directory.
    #[serde(default = "dot")]
    pub root: String,
    pub inputs: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Treat CRLF and LF as identical when hashing inputs.
    #[serde(default)]
    pub normalize_eol: bool,
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    #[serde(default)]
    pub settings: BTreeMap<String, toml::Value>,
}

fn dot() -> String {
    ".".into()
}

/// A computed key with its component table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyRecord {
    pub name: String,
    pub format: String,
    pub key: String,
    pub components: BTreeMap<String, String>,
}

/// Hashes file contents, optionally normalizing CRLF to LF.
pub fn content_hash(bytes: &[u8], normalize_eol: bool) -> String {
    let mut h = Fnv64::new();
    if normalize_eol {
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
                continue;
            }
            h.update(&bytes[i..=i]);
            i += 1;
        }
    } else {
        h.update(bytes);
    }
    hex64(h.finish())
}

/// Derives the key from a component table.
pub fn key_from_components(components: &BTreeMap<String, String>) -> String {
    let mut h = Fnv64::new();
    h.field(KEY_FORMAT.as_bytes());
    for (k, v) in components {
        h.field(k.as_bytes());
        h.field(v.as_bytes());
    }
    hex64(h.finish())
}

/// Parses `k=v` overrides; the value is parsed as TOML when possible.
pub fn parse_override(s: &str) -> Result<(String, toml::Value)> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| GdtError::Invalid(format!("override '{s}' must be key=value")))?;
    let val = toml::from_str::<BTreeMap<String, toml::Value>>(&format!("v = {v}"))
        .ok()
        .and_then(|mut m| m.remove("v"))
        .unwrap_or_else(|| toml::Value::String(v.to_string()));
    Ok((k.trim().to_string(), val))
}

/// Computes the key record for a manifest located at `manifest_path`.
pub fn compute(manifest: &CacheManifest, manifest_path: &Path) -> Result<KeyRecord> {
    let base: PathBuf = manifest_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let root = base.join(&manifest.root);
    let files = walk_files(&root)?;
    let mut components = BTreeMap::new();
    let mut matched = 0usize;
    for f in &files {
        if !manifest.inputs.iter().any(|g| glob_match(g, f)) {
            continue;
        }
        if manifest.exclude.iter().any(|g| glob_match(g, f)) {
            continue;
        }
        let bytes = read_bytes(root.join(f))?;
        components.insert(
            format!("input:{f}"),
            content_hash(&bytes, manifest.normalize_eol),
        );
        matched += 1;
    }
    if matched == 0 {
        return Err(GdtError::Invalid(format!(
            "manifest '{}' matched no input files under {}",
            manifest.name,
            root.display()
        )));
    }
    for (k, v) in &manifest.tools {
        components.insert(format!("tool:{k}"), v.trim().to_string());
    }
    for (k, v) in &manifest.settings {
        let canon = serde_json::to_string(v).map_err(|e| GdtError::Invalid(e.to_string()))?;
        components.insert(format!("setting:{k}"), canon);
    }
    let key = key_from_components(&components);
    Ok(KeyRecord {
        name: manifest.name.clone(),
        format: KEY_FORMAT.into(),
        key,
        components,
    })
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Change {
    pub component: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    pub same: bool,
    pub old_key: String,
    pub new_key: String,
    pub changes: Vec<Change>,
    /// Count of changes per category (input/tool/setting).
    pub by_category: BTreeMap<String, usize>,
}

/// Explains the difference between two key records.
pub fn explain(old: &KeyRecord, new: &KeyRecord) -> Explanation {
    let mut changes = Vec::new();
    for (k, v) in &old.components {
        match new.components.get(k) {
            None => changes.push(Change {
                component: k.clone(),
                old: Some(v.clone()),
                new: None,
            }),
            Some(nv) if nv != v => changes.push(Change {
                component: k.clone(),
                old: Some(v.clone()),
                new: Some(nv.clone()),
            }),
            _ => {}
        }
    }
    for (k, v) in &new.components {
        if !old.components.contains_key(k) {
            changes.push(Change {
                component: k.clone(),
                old: None,
                new: Some(v.clone()),
            });
        }
    }
    changes.sort_by(|a, b| a.component.cmp(&b.component));
    if old.format != new.format {
        changes.insert(
            0,
            Change {
                component: "format".into(),
                old: Some(old.format.clone()),
                new: Some(new.format.clone()),
            },
        );
    }
    let mut by_category = BTreeMap::new();
    for c in &changes {
        let cat = c.component.split(':').next().unwrap_or("other").to_string();
        *by_category.entry(cat).or_insert(0) += 1;
    }
    Explanation {
        same: old.key == new.key && changes.is_empty(),
        old_key: old.key.clone(),
        new_key: new.key.clone(),
        changes,
        by_category,
    }
}

/// Human-readable explanation.
pub fn render_explanation(e: &Explanation) -> String {
    if e.same {
        return format!("keys identical: {}\n", e.new_key);
    }
    let mut s = format!("key changed: {} -> {}\n", e.old_key, e.new_key);
    for (cat, n) in &e.by_category {
        s.push_str(&format!("  {n} {cat} change(s)\n"));
    }
    for c in &e.changes {
        let kind = match (&c.old, &c.new) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            _ => "changed",
        };
        s.push_str(&format!(
            "  [{kind}] {}: {} -> {}\n",
            c.component,
            c.old.as_deref().unwrap_or("-"),
            c.new.as_deref().unwrap_or("-")
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pairs: &[(&str, &str)]) -> KeyRecord {
        let components: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        KeyRecord {
            name: "t".into(),
            format: KEY_FORMAT.into(),
            key: key_from_components(&components),
            components,
        }
    }

    #[test]
    fn eol_normalization() {
        assert_eq!(
            content_hash(b"a\r\nb\r\n", true),
            content_hash(b"a\nb\n", true)
        );
        assert_ne!(
            content_hash(b"a\r\nb\r\n", false),
            content_hash(b"a\nb\n", false)
        );
    }

    #[test]
    fn key_is_order_independent_and_sensitive() {
        let a = rec(&[("input:a", "1"), ("tool:x", "2")]);
        let b = rec(&[("tool:x", "2"), ("input:a", "1")]);
        assert_eq!(a.key, b.key);
        let c = rec(&[("input:a", "1"), ("tool:x", "3")]);
        assert_ne!(a.key, c.key);
    }

    #[test]
    fn explain_lists_changes() {
        let a = rec(&[("input:a", "1"), ("tool:x", "2"), ("setting:q", "90")]);
        let b = rec(&[("input:a", "1"), ("tool:x", "3"), ("input:b", "9")]);
        let e = explain(&a, &b);
        assert!(!e.same);
        assert_eq!(e.changes.len(), 3);
        assert_eq!(e.by_category["tool"], 1);
        assert_eq!(e.by_category["setting"], 1);
        assert!(explain(&a, &a).same);
    }

    #[test]
    fn overrides_parse_typed_values() {
        assert_eq!(parse_override("q=80").unwrap().1, toml::Value::Integer(80));
        assert_eq!(
            parse_override("fmt=bc5").unwrap().1,
            toml::Value::String("bc5".into())
        );
        assert!(parse_override("nope").is_err());
    }
}
