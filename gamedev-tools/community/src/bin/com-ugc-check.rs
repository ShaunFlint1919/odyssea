//! com-ugc-check: user-generated content manifest validator.
//!
//! Validates level / mod / text items: name and description through the chat
//! filter, length limits, tag allow-list and required tags, tag → age-rating
//! implications, file extensions, per-file and total size limits, unsafe paths
//! (absolute or `..` traversal) and duplicate ids.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_community::filter::{Action, Filter, FilterConfig};
use gdt_community::io::{emit, exit_with, read_json, read_toml, to_json_pretty};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-ugc-check",
    version,
    about = "Validate UGC manifests: text filter, lengths, tags, age-rating flags, file limits"
)]
struct Cli {
    /// Rules (TOML).
    #[arg(long)]
    rules: PathBuf,
    /// Manifest (JSON with an `items` array).
    #[arg(long)]
    manifest: PathBuf,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
struct KindRules {
    name_max: usize,
    desc_min: usize,
    desc_max: usize,
    #[serde(default)]
    required_tags_any: Vec<String>,
    allowed_extensions: Vec<String>,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct Implication {
    tag: String,
    flag: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Rules {
    #[serde(default)]
    filter: Option<String>,
    #[serde(default = "d_max_tags")]
    max_tags: usize,
    #[serde(default)]
    allowed_tags: Vec<String>,
    kinds: BTreeMap<String, KindRules>,
    #[serde(default)]
    tag_implies_rating: Vec<Implication>,
}

fn d_max_tags() -> usize {
    10
}

#[derive(Debug, Clone, Deserialize)]
struct FileEntry {
    path: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct Item {
    id: String,
    kind: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    rating: BTreeMap<String, bool>,
    #[serde(default)]
    files: Vec<FileEntry>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
struct Finding {
    id: String,
    level: &'static str,
    rule: &'static str,
    message: String,
}

struct Checker {
    rules: Rules,
    filter: Option<Filter>,
}

fn unsafe_path(p: &str) -> bool {
    p.starts_with('/')
        || p.starts_with('\\')
        || p.contains(':')
        || p.split(['/', '\\']).any(|seg| seg == "..")
}

impl Checker {
    fn check(&self, items: &[Item]) -> Vec<Finding> {
        let mut out = Vec::new();
        let mut ids = BTreeSet::new();
        for it in items {
            let mut f = |level: &'static str, rule: &'static str, message: String| {
                out.push(Finding {
                    id: it.id.clone(),
                    level,
                    rule,
                    message,
                })
            };
            if !ids.insert(it.id.as_str()) {
                f(
                    "error",
                    "duplicate-id",
                    format!("id {:?} used more than once", it.id),
                );
            }
            let Some(k) = self.rules.kinds.get(&it.kind) else {
                f(
                    "error",
                    "unknown-kind",
                    format!("unknown kind {:?}", it.kind),
                );
                continue;
            };
            let nlen = it.name.chars().count();
            if nlen == 0 || nlen > k.name_max {
                f(
                    "error",
                    "name-length",
                    format!("name length {nlen} not in 1..={}", k.name_max),
                );
            }
            let dlen = it.description.chars().count();
            if dlen < k.desc_min || dlen > k.desc_max {
                f(
                    "error",
                    "description-length",
                    format!(
                        "description length {dlen} not in {}..={}",
                        k.desc_min, k.desc_max
                    ),
                );
            }
            if let Some(fl) = &self.filter {
                let v = fl.check(&it.name);
                if v.action >= Action::Flag {
                    let terms: Vec<&str> = v.hits.iter().map(|h| h.category.as_str()).collect();
                    f(
                        "error",
                        "name-filter",
                        format!("name hits filter ({})", terms.join(",")),
                    );
                }
                let v = fl.check(&it.description);
                if v.action >= Action::Mask {
                    let terms: Vec<&str> = v.hits.iter().map(|h| h.category.as_str()).collect();
                    f(
                        "error",
                        "description-filter",
                        format!(
                            "description hits filter ({}), action {:?}",
                            terms.join(","),
                            v.action
                        ),
                    );
                } else if v.action == Action::Flag {
                    f(
                        "warning",
                        "description-filter",
                        "description flagged for review".into(),
                    );
                }
            }
            let mut seen = BTreeSet::new();
            for t in &it.tags {
                if !seen.insert(t.as_str()) {
                    f("warning", "duplicate-tag", format!("tag {t:?} repeated"));
                }
                if !self.rules.allowed_tags.is_empty() && !self.rules.allowed_tags.contains(t) {
                    f("error", "unknown-tag", format!("tag {t:?} not allowed"));
                }
            }
            if seen.len() > self.rules.max_tags {
                f(
                    "error",
                    "too-many-tags",
                    format!("{} tags > {}", seen.len(), self.rules.max_tags),
                );
            }
            if !k.required_tags_any.is_empty()
                && !k
                    .required_tags_any
                    .iter()
                    .any(|r| seen.contains(r.as_str()))
            {
                f(
                    "error",
                    "required-tag",
                    format!("needs one of {:?}", k.required_tags_any),
                );
            }
            for imp in &self.rules.tag_implies_rating {
                if seen.contains(imp.tag.as_str())
                    && !it.rating.get(&imp.flag).copied().unwrap_or(false)
                {
                    f(
                        "error",
                        "age-rating",
                        format!("tag {:?} requires rating flag {:?}", imp.tag, imp.flag),
                    );
                }
            }
            let mut total = 0u64;
            for file in &it.files {
                total += file.size_bytes;
                if unsafe_path(&file.path) {
                    f(
                        "error",
                        "unsafe-path",
                        format!("unsafe path {:?}", file.path),
                    );
                }
                let ext = Path::new(&file.path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !k.allowed_extensions.contains(&ext) {
                    f(
                        "error",
                        "file-type",
                        format!("{:?}: extension {ext:?} not allowed", file.path),
                    );
                }
                if file.size_bytes > k.max_file_bytes {
                    f(
                        "error",
                        "file-size",
                        format!(
                            "{:?}: {} bytes > {}",
                            file.path, file.size_bytes, k.max_file_bytes
                        ),
                    );
                }
            }
            if total > k.max_total_bytes {
                f(
                    "error",
                    "total-size",
                    format!("total {total} bytes > {}", k.max_total_bytes),
                );
            }
        }
        out
    }
}

fn load(rules_path: &Path) -> Result<Checker> {
    let rules: Rules = read_toml(rules_path)?;
    let filter = match &rules.filter {
        Some(f) => {
            let p = rules_path.parent().unwrap_or(Path::new(".")).join(f);
            let c: FilterConfig = read_toml(&p)?;
            Some(Filter::new(c)?)
        }
        None => None,
    };
    Ok(Checker { rules, filter })
}

fn run(cli: Cli) -> Result<bool> {
    let checker = load(&cli.rules)?;
    let m: Manifest = read_json(&cli.manifest)?;
    let findings = checker.check(&m.items);
    let errors = findings.iter().filter(|f| f.level == "error").count();
    let warnings = findings.len() - errors;
    let ok = errors == 0 && (!cli.strict || warnings == 0);
    let text = if cli.json {
        to_json_pretty(
            &serde_json::json!({"items": m.items.len(), "errors": errors,
            "warnings": warnings, "ok": ok, "findings": findings}),
        )
    } else {
        let mut s = String::new();
        for f in &findings {
            s.push_str(&format!(
                "{:<7} {:<8} {:<18} {}\n",
                f.level, f.id, f.rule, f.message
            ));
        }
        s.push_str(&format!(
            "{} item(s): {errors} error(s), {warnings} warning(s) -> {}",
            m.items.len(),
            if ok { "PASS" } else { "FAIL" }
        ));
        s
    };
    emit(cli.out.as_deref(), &text)?;
    Ok(ok)
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-ugc-check failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker() -> Checker {
        let rules: Rules = toml::from_str(
            r#"
allowed_tags = ["pvp", "horror", "coop"]
[kinds.level]
name_max = 20
desc_min = 5
desc_max = 100
required_tags_any = ["pvp", "coop"]
allowed_extensions = ["map"]
max_file_bytes = 100
max_total_bytes = 150
[[tag_implies_rating]]
tag = "horror"
flag = "fear"
"#,
        )
        .unwrap();
        let filter: FilterConfig = toml::from_str(
            "[[terms]]\nterm=\"badword\"\ncategory=\"profanity\"\nseverity=\"medium\"\n",
        )
        .unwrap();
        Checker {
            rules,
            filter: Some(Filter::new(filter).unwrap()),
        }
    }

    fn item(name: &str, tags: &[&str], files: &[(&str, u64)]) -> Item {
        Item {
            id: "x".into(),
            kind: "level".into(),
            name: name.into(),
            description: "a fine level".into(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            rating: BTreeMap::new(),
            files: files
                .iter()
                .map(|(p, s)| FileEntry {
                    path: p.to_string(),
                    size_bytes: *s,
                })
                .collect(),
        }
    }

    #[test]
    fn clean_item_passes() {
        assert!(checker()
            .check(&[item("Nice Map", &["coop"], &[("a.map", 50)])])
            .is_empty());
    }

    #[test]
    fn catches_each_rule() {
        let f = checker().check(&[item(
            "b.a.d.w.o.r.d",
            &["horror"],
            &[("../x.map", 120), ("b.exe", 40)],
        )]);
        let rules: BTreeSet<&str> = f.iter().map(|x| x.rule).collect();
        for r in [
            "name-filter",
            "required-tag",
            "age-rating",
            "unsafe-path",
            "file-type",
            "file-size",
            "total-size",
        ] {
            assert!(rules.contains(r), "missing {r}: {f:?}");
        }
        assert!(unsafe_path("C:\\win") && unsafe_path("/etc/x") && !unsafe_path("dir/a.map"));
    }
}
