//! `ship-deps`: asset dependency graph builder.
//!
//! Scans a project tree for references (JSON/TOML keys and textual prefix
//! patterns), then reports missing references, dead assets unreachable from
//! the configured roots, and dependency cycles (Tarjan SCC). Emits DOT.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::{glob_match, join_relative, normalize_path, read_string, walk_files, Result};

/// A textual reference pattern: `prefix` followed by path characters.
#[derive(Debug, Clone, Deserialize)]
pub struct PrefixPattern {
    pub prefix: String,
    /// Resolve relative to the referencing file instead of the project root.
    #[serde(default)]
    pub relative: bool,
}

/// `deps.toml` configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct DepsConfig {
    /// Root assets (always alive).
    pub roots: Vec<String>,
    /// Globs of files whose contents are scanned for references.
    #[serde(default = "default_scan")]
    pub scan: Vec<String>,
    /// JSON/TOML keys whose string (or string-array) values are references.
    #[serde(default)]
    pub json_keys: Vec<String>,
    /// Textual prefix patterns.
    #[serde(default, rename = "pattern")]
    pub patterns: Vec<PrefixPattern>,
    /// Globs excluded from dead-asset reporting.
    #[serde(default)]
    pub ignore_dead: Vec<String>,
    /// Treat dead assets as a failure.
    #[serde(default)]
    pub fail_on_dead: bool,
}

fn default_scan() -> Vec<String> {
    vec!["**/*.json".into(), "**/*.toml".into(), "**/*.txt".into()]
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingRef {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DepsReport {
    pub files: usize,
    pub edges: Vec<(String, String)>,
    pub missing: Vec<MissingRef>,
    pub dead: Vec<String>,
    pub cycles: Vec<Vec<String>>,
    pub passed: bool,
}

fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-')
}

/// Extracts references from text using prefix patterns.
pub fn scan_prefixes(text: &str, patterns: &[PrefixPattern]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for pat in patterns {
        if pat.prefix.is_empty() {
            continue;
        }
        let mut start = 0;
        while let Some(pos) = text[start..].find(&pat.prefix) {
            let begin = start + pos + pat.prefix.len();
            let rest = &text[begin..];
            let end = rest.find(|c: char| !is_path_char(c)).unwrap_or(rest.len());
            let r = rest[..end].trim_end_matches('.');
            if !r.is_empty() {
                out.push((r.to_string(), pat.relative));
            }
            start = begin;
        }
    }
    out
}

/// Extracts references from structured data under the configured keys.
pub fn scan_structured(v: &Value, keys: &[String], out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                if keys.iter().any(|key| key == k) {
                    match child {
                        Value::String(s) => out.push(s.clone()),
                        Value::Array(items) => {
                            for it in items {
                                if let Value::String(s) = it {
                                    out.push(s.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                scan_structured(child, keys, out);
            }
        }
        Value::Array(items) => {
            for it in items {
                scan_structured(it, keys, out);
            }
        }
        _ => {}
    }
}

/// Resolves a raw reference string from file `from` into a project path.
pub fn resolve(from: &str, raw: &str, relative: bool) -> String {
    let r = raw.trim();
    if let Some(stripped) = r.strip_prefix("res://") {
        return normalize_path(stripped);
    }
    if relative || r.starts_with("./") || r.starts_with("../") {
        join_relative(from, r)
    } else {
        normalize_path(r)
    }
}

/// Builds the edge list for the project at `root`.
pub fn collect_edges(
    root: &Path,
    cfg: &DepsConfig,
    files: &[String],
) -> Result<Vec<(String, String)>> {
    let mut edges = BTreeSet::new();
    for f in files {
        if !cfg.scan.iter().any(|g| glob_match(g, f)) {
            continue;
        }
        let text = read_string(root.join(f))?;
        let mut refs: Vec<(String, bool)> = scan_prefixes(&text, &cfg.patterns);
        if !cfg.json_keys.is_empty() {
            let parsed: Option<Value> = if f.ends_with(".json") {
                serde_json::from_str(&text).ok()
            } else if f.ends_with(".toml") {
                toml::from_str::<toml::Value>(&text)
                    .ok()
                    .and_then(|t| serde_json::to_value(t).ok())
            } else {
                None
            };
            if let Some(v) = parsed {
                let mut found = Vec::new();
                scan_structured(&v, &cfg.json_keys, &mut found);
                refs.extend(found.into_iter().map(|s| (s, false)));
            }
        }
        for (raw, rel) in refs {
            let target = resolve(f, &raw, rel);
            if !target.is_empty() {
                edges.insert((f.clone(), target));
            }
        }
    }
    Ok(edges.into_iter().collect())
}

/// Tarjan strongly-connected components; returns components that form
/// cycles (size > 1, or a self-loop).
pub fn find_cycles(nodes: &[String], adj: &BTreeMap<String, Vec<String>>) -> Vec<Vec<String>> {
    struct St<'a> {
        adj: &'a BTreeMap<String, Vec<String>>,
        index: BTreeMap<&'a str, usize>,
        low: BTreeMap<&'a str, usize>,
        on_stack: BTreeSet<&'a str>,
        stack: Vec<&'a str>,
        next: usize,
        out: Vec<Vec<String>>,
    }
    fn strong<'a>(st: &mut St<'a>, v: &'a str) {
        st.index.insert(v, st.next);
        st.low.insert(v, st.next);
        st.next += 1;
        st.stack.push(v);
        st.on_stack.insert(v);
        if let Some(succ) = st.adj.get(v) {
            for w in succ {
                let w = w.as_str();
                if !st.index.contains_key(w) {
                    strong(st, w);
                    let lw = st.low[w];
                    let lv = st.low[v];
                    st.low.insert(v, lv.min(lw));
                } else if st.on_stack.contains(w) {
                    let iw = st.index[w];
                    let lv = st.low[v];
                    st.low.insert(v, lv.min(iw));
                }
            }
        }
        if st.low[v] == st.index[v] {
            let mut comp = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.remove(w);
                comp.push(w.to_string());
                if w == v {
                    break;
                }
            }
            let self_loop = st.adj.get(v).is_some_and(|s| s.iter().any(|x| x == v));
            if comp.len() > 1 || self_loop {
                comp.sort();
                st.out.push(comp);
            }
        }
    }
    let mut st = St {
        adj,
        index: BTreeMap::new(),
        low: BTreeMap::new(),
        on_stack: BTreeSet::new(),
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for n in nodes {
        if !st.index.contains_key(n.as_str()) {
            strong(&mut st, n);
        }
    }
    st.out.sort();
    st.out
}

/// Full analysis of a project tree.
pub fn analyze(root: &Path, cfg: &DepsConfig) -> Result<DepsReport> {
    let files = walk_files(root)?;
    let file_set: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let edges = collect_edges(root, cfg, &files)?;

    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut missing = Vec::new();
    for (a, b) in &edges {
        if file_set.contains(b.as_str()) {
            adj.entry(a.clone()).or_default().push(b.clone());
        } else {
            missing.push(MissingRef {
                from: a.clone(),
                to: b.clone(),
            });
        }
    }
    for r in &cfg.roots {
        let r = normalize_path(r);
        if !file_set.contains(r.as_str()) {
            missing.push(MissingRef {
                from: "<roots>".into(),
                to: r,
            });
        }
    }
    missing.sort();

    // BFS reachability from roots
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = cfg
        .roots
        .iter()
        .map(|r| normalize_path(r))
        .filter(|r| file_set.contains(r.as_str()))
        .collect();
    while let Some(n) = queue.pop_front() {
        if !seen.insert(n.clone()) {
            continue;
        }
        for s in adj.get(&n).into_iter().flatten() {
            if !seen.contains(s) {
                queue.push_back(s.clone());
            }
        }
    }
    let dead: Vec<String> = files
        .iter()
        .filter(|f| !seen.contains(*f))
        .filter(|f| !cfg.ignore_dead.iter().any(|g| glob_match(g, f)))
        .cloned()
        .collect();

    let cycles = find_cycles(&files, &adj);
    let passed = missing.is_empty() && cycles.is_empty() && (!cfg.fail_on_dead || dead.is_empty());
    Ok(DepsReport {
        files: files.len(),
        edges,
        missing,
        dead,
        cycles,
        passed,
    })
}

fn dot_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Renders the report as a Graphviz DOT graph.
pub fn to_dot(rep: &DepsReport) -> String {
    let dead: BTreeSet<&str> = rep.dead.iter().map(String::as_str).collect();
    let missing: BTreeSet<&str> = rep.missing.iter().map(|m| m.to.as_str()).collect();
    let mut in_cycle: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, c) in rep.cycles.iter().enumerate() {
        for n in c {
            in_cycle.insert(n.as_str(), i);
        }
    }
    let mut nodes: BTreeSet<&str> = BTreeSet::new();
    for (a, b) in &rep.edges {
        nodes.insert(a);
        nodes.insert(b);
    }
    nodes.extend(dead.iter().copied());
    let mut s = String::from("digraph assets {\n  rankdir=LR;\n  node [shape=box, fontsize=10];\n");
    for n in &nodes {
        let style = if missing.contains(n) {
            ", color=red, style=dashed, label=\"MISSING\\n".to_string() + &dot_escape(n) + "\""
        } else if dead.contains(n) {
            ", color=gray, fontcolor=gray".to_string()
        } else if in_cycle.contains_key(n) {
            ", color=orange".to_string()
        } else {
            String::new()
        };
        s.push_str(&format!(
            "  \"{}\" [id=\"{}\"{}];\n",
            dot_escape(n),
            dot_escape(n),
            style
        ));
    }
    for (a, b) in &rep.edges {
        let same_cycle = matches!((in_cycle.get(a.as_str()), in_cycle.get(b.as_str())), (Some(x), Some(y)) if x == y);
        let attr = if same_cycle {
            " [color=orange, penwidth=2]"
        } else if missing.contains(b.as_str()) {
            " [color=red]"
        } else {
            ""
        };
        s.push_str(&format!(
            "  \"{}\" -> \"{}\"{};\n",
            dot_escape(a),
            dot_escape(b),
            attr
        ));
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prefix_scanning_and_resolution() {
        let pats = vec![
            PrefixPattern {
                prefix: "res://".into(),
                relative: false,
            },
            PrefixPattern {
                prefix: "#include ".into(),
                relative: true,
            },
        ];
        let refs = scan_prefixes(
            "load res://tex/a.png. then\n#include ../common.txt\n",
            &pats,
        );
        assert_eq!(
            refs,
            vec![("tex/a.png".into(), false), ("../common.txt".into(), true)]
        );
        assert_eq!(resolve("lvl/x.txt", "../common.txt", true), "common.txt");
        assert_eq!(resolve("lvl/x.json", "res://a/b.png", false), "a/b.png");
        assert_eq!(resolve("lvl/x.json", "./b.png", false), "lvl/b.png");
    }

    #[test]
    fn structured_scanning() {
        let v = json!({"mesh": "m.obj", "parts": [{"texture": "t.png"}], "includes": ["a", "b"], "name": "x"});
        let mut out = Vec::new();
        scan_structured(
            &v,
            &["mesh".into(), "texture".into(), "includes".into()],
            &mut out,
        );
        out.sort();
        assert_eq!(out, vec!["a", "b", "m.obj", "t.png"]);
    }

    #[test]
    fn tarjan_finds_cycles_and_self_loops() {
        let nodes: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let mut adj = BTreeMap::new();
        adj.insert("a".to_string(), vec!["b".to_string()]);
        adj.insert("b".to_string(), vec!["c".to_string()]);
        adj.insert("c".to_string(), vec!["a".to_string()]);
        adj.insert("d".to_string(), vec!["d".to_string()]);
        let cycles = find_cycles(&nodes, &adj);
        assert_eq!(cycles, vec![vec!["a", "b", "c"], vec!["d"]]);
    }

    #[test]
    fn dot_marks_missing() {
        let rep = DepsReport {
            files: 1,
            edges: vec![("a".into(), "b".into())],
            missing: vec![MissingRef {
                from: "a".into(),
                to: "b".into(),
            }],
            dead: vec![],
            cycles: vec![],
            passed: false,
        };
        let dot = to_dot(&rep);
        assert!(dot.contains("MISSING"));
        assert!(dot.contains("\"a\" -> \"b\" [color=red]"));
    }
}
