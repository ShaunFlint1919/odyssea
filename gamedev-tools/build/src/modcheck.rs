//! `ship-mod-check`: mod package validator.
//!
//! Validates each mod's `mod.toml` (id, semver, game-version range), its
//! file list (path traversal, absolute paths, forbidden file types, size
//! budget), then resolves dependencies across the whole mod set (missing,
//! version-incompatible, conflicts, cycles) and computes a load order.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::common::{read_toml, walk_files, GdtError, Result, Version};

/// One comparator of a version requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmp {
    Ge(Version),
    Gt(Version),
    Le(Version),
    Lt(Version),
    Eq(Version),
}

/// A comma-separated (AND) set of comparators; `^` and `~` expand to ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq(pub Vec<Cmp>);

impl VersionReq {
    pub fn parse(s: &str) -> Result<Self> {
        let mut out = Vec::new();
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if part == "*" {
                continue;
            }
            let (op, rest) = ["^", "~", ">=", "<=", ">", "<", "="]
                .iter()
                .find_map(|op| part.strip_prefix(op).map(|r| (*op, r.trim())))
                .unwrap_or(("=", part));
            let v = Version::parse(rest)?;
            match op {
                "^" => {
                    out.push(Cmp::Ge(v));
                    out.push(Cmp::Lt(if v.major > 0 {
                        Version::new(v.major + 1, 0, 0)
                    } else {
                        Version::new(0, v.minor + 1, 0)
                    }));
                }
                "~" => {
                    out.push(Cmp::Ge(v));
                    out.push(Cmp::Lt(Version::new(v.major, v.minor + 1, 0)));
                }
                ">=" => out.push(Cmp::Ge(v)),
                "<=" => out.push(Cmp::Le(v)),
                ">" => out.push(Cmp::Gt(v)),
                "<" => out.push(Cmp::Lt(v)),
                _ => out.push(Cmp::Eq(v)),
            }
        }
        Ok(VersionReq(out))
    }

    pub fn matches(&self, v: Version) -> bool {
        self.0.iter().all(|c| match c {
            Cmp::Ge(x) => v >= *x,
            Cmp::Gt(x) => v > *x,
            Cmp::Le(x) => v <= *x,
            Cmp::Lt(x) => v < *x,
            Cmp::Eq(x) => v == *x,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModManifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub version: String,
    pub game_version: String,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedMod {
    pub dir: PathBuf,
    pub manifest: ModManifest,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Issue {
    pub module: String,
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModReport {
    pub game_version: String,
    pub mods: Vec<String>,
    pub load_order: Vec<String>,
    pub issues: Vec<Issue>,
    pub errors: usize,
    pub passed: bool,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub forbidden_ext: Vec<String>,
    pub max_bytes: Option<u64>,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            forbidden_ext: [
                "exe", "dll", "so", "dylib", "bat", "cmd", "sh", "ps1", "msi", "com", "scr", "vbs",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            max_bytes: None,
        }
    }
}

/// Finds mod directories: a path containing `mod.toml`, or the immediate
/// subdirectories of a path that contain one.
pub fn discover(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = BTreeSet::new();
    for p in paths {
        if p.join("mod.toml").is_file() {
            out.insert(p.clone());
            continue;
        }
        let rd = std::fs::read_dir(p).map_err(|e| GdtError::io(p, e))?;
        for e in rd.flatten() {
            if e.path().join("mod.toml").is_file() {
                out.insert(e.path());
            }
        }
    }
    if out.is_empty() {
        return Err(GdtError::Invalid("no mod.toml found in given paths".into()));
    }
    Ok(out.into_iter().collect())
}

/// Checks a relative path for traversal / absolute / drive prefixes.
pub fn unsafe_path(p: &str) -> Option<&'static str> {
    let unified = p.replace('\\', "/");
    if unified.starts_with('/') {
        return Some("absolute path");
    }
    if unified.len() >= 2 && unified.as_bytes()[1] == b':' {
        return Some("drive-letter path");
    }
    if unified.split('/').any(|s| s == "..") {
        return Some("path traversal");
    }
    if unified.split('/').any(|s| s.starts_with('.') && s != ".") {
        return Some("hidden file or directory");
    }
    None
}

fn valid_id(id: &str) -> bool {
    (3..=40).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
}

/// Per-mod checks (manifest + files).
pub fn check_mod(
    m: &LoadedMod,
    game: Version,
    policy: &Policy,
    issues: &mut Vec<Issue>,
) -> Result<()> {
    let id = m.manifest.id.clone();
    let mut err = |msg: String| {
        issues.push(Issue {
            module: id.clone(),
            severity: "error".into(),
            message: msg,
        })
    };
    if !valid_id(&m.manifest.id) {
        err(format!(
            "invalid id '{}' (lowercase a-z0-9-_, 3-40 chars)",
            m.manifest.id
        ));
    }
    if Version::parse(&m.manifest.version).is_err() {
        err(format!("invalid version '{}'", m.manifest.version));
    }
    match VersionReq::parse(&m.manifest.game_version) {
        Err(_) => err(format!(
            "invalid game_version range '{}'",
            m.manifest.game_version
        )),
        Ok(r) if !r.matches(game) => err(format!(
            "requires game {} but game is {game}",
            m.manifest.game_version
        )),
        _ => {}
    }
    let actual = walk_files(&m.dir)?;
    let actual_set: BTreeSet<&str> = actual.iter().map(String::as_str).collect();
    if let Some(e) = &m.manifest.entry {
        if let Some(why) = unsafe_path(e) {
            err(format!("entry '{e}': {why}"));
        } else if !actual_set.contains(e.as_str()) {
            err(format!("entry '{e}' does not exist"));
        }
    }
    for f in &m.manifest.files {
        if let Some(why) = unsafe_path(f) {
            err(format!("declared file '{f}': {why}"));
        } else if !actual_set.contains(f.as_str()) {
            err(format!("declared file '{f}' is missing"));
        }
    }
    let mut total = 0u64;
    for f in &actual {
        let ext = f.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if ext.is_some_and(|e| policy.forbidden_ext.contains(&e)) {
            err(format!("forbidden file type: {f}"));
        }
        if let Some(why) = unsafe_path(f) {
            err(format!("file '{f}': {why}"));
        }
        total += std::fs::metadata(m.dir.join(f))
            .map(|md| md.len())
            .unwrap_or(0);
    }
    if let Some(max) = policy.max_bytes {
        if total > max {
            err(format!("package is {total} bytes, budget {max}"));
        }
    }
    Ok(())
}

/// Kahn topological sort over dependency edges (dep loads first). Returns
/// the order and the set of mods left in cycles.
pub fn load_order(deps: &BTreeMap<String, Vec<String>>) -> (Vec<String>, Vec<String>) {
    let mut indeg: BTreeMap<&str, usize> = deps.keys().map(|k| (k.as_str(), 0)).collect();
    let mut rev: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (m, ds) in deps {
        for d in ds {
            if deps.contains_key(d) {
                *indeg.get_mut(m.as_str()).expect("key") += 1;
                rev.entry(d.as_str()).or_default().push(m.as_str());
            }
        }
    }
    let mut ready: BTreeSet<&str> = indeg
        .iter()
        .filter(|(_, &n)| n == 0)
        .map(|(k, _)| *k)
        .collect();
    let mut order = Vec::new();
    while let Some(&n) = ready.iter().next() {
        ready.remove(n);
        order.push(n.to_string());
        for &m in rev.get(n).into_iter().flatten() {
            let e = indeg.get_mut(m).expect("key");
            *e -= 1;
            if *e == 0 {
                ready.insert(m);
            }
        }
    }
    let stuck = indeg
        .iter()
        .filter(|(k, _)| !order.iter().any(|o| o == *k))
        .map(|(k, _)| k.to_string())
        .collect();
    (order, stuck)
}

/// Loads and validates a set of mods.
pub fn check_all(dirs: &[PathBuf], game: Version, policy: &Policy) -> Result<ModReport> {
    let mut mods = Vec::new();
    let mut issues = Vec::new();
    for d in dirs {
        let manifest: ModManifest = read_toml(d.join("mod.toml"))?;
        mods.push(LoadedMod {
            dir: d.clone(),
            manifest,
        });
    }
    let mut by_id: BTreeMap<String, &LoadedMod> = BTreeMap::new();
    for m in &mods {
        check_mod(m, game, policy, &mut issues)?;
        if by_id.insert(m.manifest.id.clone(), m).is_some() {
            issues.push(Issue {
                module: m.manifest.id.clone(),
                severity: "error".into(),
                message: format!("duplicate mod id (also in {})", dir_name(&m.dir)),
            });
        }
    }
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, m) in &by_id {
        let entry = graph.entry(id.clone()).or_default();
        for (dep, req) in &m.manifest.dependencies {
            entry.push(dep.clone());
            let msg = match (by_id.get(dep), VersionReq::parse(req)) {
                (_, Err(_)) => Some(format!("dependency '{dep}' has invalid range '{req}'")),
                (None, _) => Some(format!("missing dependency '{dep}' ({req})")),
                (Some(dm), Ok(r)) => match Version::parse(&dm.manifest.version) {
                    Ok(v) if r.matches(v) => None,
                    Ok(v) => Some(format!("dependency '{dep}' {v} does not satisfy {req}")),
                    Err(_) => None, // already reported on the dependency itself
                },
            };
            if let Some(message) = msg {
                issues.push(Issue {
                    module: id.clone(),
                    severity: "error".into(),
                    message,
                });
            }
        }
        for c in &m.manifest.conflicts {
            if by_id.contains_key(c) && id < c {
                issues.push(Issue {
                    module: id.clone(),
                    severity: "error".into(),
                    message: format!("conflicts with installed mod '{c}'"),
                });
            }
        }
    }
    // conflicts declared only on the other side (c < id) are caught here
    for (id, m) in &by_id {
        for c in &m.manifest.conflicts {
            if by_id.contains_key(c) && id > c {
                let already = by_id[c].manifest.conflicts.contains(id);
                if !already {
                    issues.push(Issue {
                        module: id.clone(),
                        severity: "error".into(),
                        message: format!("conflicts with installed mod '{c}'"),
                    });
                }
            }
        }
    }
    let (order, stuck) = load_order(&graph);
    if !stuck.is_empty() {
        issues.push(Issue {
            module: stuck.join(","),
            severity: "error".into(),
            message: "dependency cycle".into(),
        });
    }
    issues.sort();
    let errors = issues.iter().filter(|i| i.severity == "error").count();
    Ok(ModReport {
        game_version: game.to_string(),
        mods: by_id.keys().cloned().collect(),
        load_order: order,
        passed: errors == 0,
        errors,
        issues,
    })
}

fn dir_name(p: &Path) -> String {
    p.display().to_string()
}

pub fn render(rep: &ModReport) -> String {
    let mut s = format!(
        "{} mod(s) checked against game {}\n",
        rep.mods.len(),
        rep.game_version
    );
    s.push_str(&format!("load order: {}\n", rep.load_order.join(" -> ")));
    for i in &rep.issues {
        s.push_str(&format!("  [{}] {}: {}\n", i.severity, i.module, i.message));
    }
    s.push_str(if rep.passed { "PASSED\n" } else { "FAILED\n" });
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_requirements() {
        let r = VersionReq::parse(">=1.2.0, <2.0.0").unwrap();
        assert!(r.matches(Version::new(1, 9, 9)));
        assert!(!r.matches(Version::new(2, 0, 0)));
        let caret = VersionReq::parse("^0.3.1").unwrap();
        assert!(caret.matches(Version::new(0, 3, 5)));
        assert!(!caret.matches(Version::new(0, 4, 0)));
        let tilde = VersionReq::parse("~1.4").unwrap();
        assert!(tilde.matches(Version::new(1, 4, 7)));
        assert!(!tilde.matches(Version::new(1, 5, 0)));
        assert!(VersionReq::parse("*")
            .unwrap()
            .matches(Version::new(9, 9, 9)));
        assert!(VersionReq::parse(">=abc").is_err());
    }

    #[test]
    fn unsafe_paths() {
        assert_eq!(unsafe_path("../../etc/passwd"), Some("path traversal"));
        assert_eq!(unsafe_path("/abs"), Some("absolute path"));
        assert_eq!(unsafe_path("C:\\x"), Some("drive-letter path"));
        assert_eq!(unsafe_path("ui/.hidden"), Some("hidden file or directory"));
        assert_eq!(unsafe_path("ui/layout.json"), None);
        assert!(valid_id("better-ui"));
        assert!(!valid_id("Bad Id"));
    }

    #[test]
    fn topo_order_and_cycles() {
        let mut g = BTreeMap::new();
        g.insert("ui".to_string(), vec!["core".to_string()]);
        g.insert("core".to_string(), vec![]);
        g.insert(
            "maps".to_string(),
            vec!["core".to_string(), "ui".to_string()],
        );
        let (order, stuck) = load_order(&g);
        assert_eq!(order, vec!["core", "ui", "maps"]);
        assert!(stuck.is_empty());
        g.insert("core".to_string(), vec!["maps".to_string()]);
        let (_, stuck) = load_order(&g);
        assert_eq!(stuck.len(), 3);
    }
}
