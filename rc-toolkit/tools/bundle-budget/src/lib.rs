//! Build-size budget checking for CI.
//!
//! Files are assigned to the *first* category whose `include` globs match
//! (and `exclude` globs don't). Each category can have soft/hard limits on
//! its total and per file, measured raw or gzip-compressed (what the CDN
//! actually ships for web builds). Results can be diffed against a baseline
//! JSON from the main branch to spot growth early.

use anyhow::{bail, Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, PartialOrd, Ord)]
pub struct ByteSize(pub u64);

impl ByteSize {
    pub fn parse(s: &str) -> Result<ByteSize> {
        let s = s.trim();
        let split = s
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(s.len());
        let (num, unit) = s.split_at(split);
        let n: f64 = num
            .trim()
            .parse()
            .with_context(|| format!("bad size '{s}'"))?;
        let mul: f64 = match unit.trim().to_ascii_lowercase().as_str() {
            "" | "b" => 1.0,
            "kb" => 1e3,
            "mb" => 1e6,
            "gb" => 1e9,
            "k" | "kib" => 1024.0,
            "m" | "mib" => 1024.0 * 1024.0,
            "g" | "gib" => 1024.0 * 1024.0 * 1024.0,
            u => bail!("unknown size unit '{u}' in '{s}' (use B, KB, MB, KiB, MiB, GiB)"),
        };
        Ok(ByteSize((n * mul).round() as u64))
    }
}

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            N(u64),
            S(String),
        }
        match Raw::deserialize(d)? {
            Raw::N(n) => Ok(ByteSize(n)),
            Raw::S(s) => ByteSize::parse(&s).map_err(serde::de::Error::custom),
        }
    }
}

pub fn human(b: u64) -> String {
    const U: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.2} {}", U[i])
    }
}

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Measure {
    #[default]
    Raw,
    Gzip,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Limits {
    pub soft_limit: Option<ByteSize>,
    pub hard_limit: Option<ByteSize>,
    pub per_file_soft: Option<ByteSize>,
    pub per_file_hard: Option<ByteSize>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Category {
    pub name: String,
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub measure: Measure,
    #[serde(flatten)]
    pub limits: Limits,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub top: usize,
    /// Soft-fail when a category grows more than this % vs baseline.
    pub max_growth_pct: Option<f64>,
    /// Files that are always ignored (sourcemaps, etc.).
    pub ignore: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            top: 10,
            max_growth_pct: None,
            ignore: vec!["**/*.map".into(), "**/.DS_Store".into()],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct BudgetConfig {
    #[serde(default)]
    pub settings: Settings,
    #[serde(rename = "category", default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub total: Option<Limits>,
    #[serde(default)]
    pub uncategorized: Option<Limits>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Baseline {
    pub total: u64,
    pub categories: BTreeMap<String, u64>,
    pub files: BTreeMap<String, u64>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Soft,
    Hard,
}

#[derive(Serialize, Clone, Debug)]
pub struct FileEntry {
    pub path: String,
    pub category: String,
    pub raw: u64,
    pub gzip: Option<u64>,
    /// The size budgets are applied to (raw or gzip per category).
    pub measured: u64,
    pub baseline: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CategoryReport {
    pub name: String,
    pub measure: Measure,
    pub files: usize,
    pub measured: u64,
    pub raw: u64,
    pub soft_limit: Option<u64>,
    pub hard_limit: Option<u64>,
    pub baseline: Option<u64>,
    pub level: Level,
}

#[derive(Serialize, Clone, Debug)]
pub struct Violation {
    pub level: Level,
    pub scope: String,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Report {
    pub root: String,
    pub total: u64,
    pub total_baseline: Option<u64>,
    pub categories: Vec<CategoryReport>,
    pub top: Vec<FileEntry>,
    pub new_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub violations: Vec<Violation>,
    pub level: Level,
}

fn globset(patterns: &[String]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(Glob::new(p).with_context(|| format!("bad glob '{p}'"))?);
    }
    Ok(b.build()?)
}

/// Counts gzip bytes without buffering the compressed output.
pub fn gzip_size(path: &Path) -> Result<u64> {
    struct Counter(u64);
    impl Write for Counter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len() as u64;
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut enc = flate2::write::GzEncoder::new(Counter(0), flate2::Compression::new(9));
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        enc.write_all(&buf[..n])?;
    }
    Ok(enc.finish()?.0)
}

fn check(
    level: &mut Level,
    v: &mut Vec<Violation>,
    scope: &str,
    value: u64,
    soft: Option<ByteSize>,
    hard: Option<ByteSize>,
    what: &str,
) {
    if let Some(h) = hard.filter(|h| value > h.0) {
        v.push(Violation {
            level: Level::Hard,
            scope: scope.into(),
            message: format!(
                "{what} {} exceeds HARD limit {} by {}",
                human(value),
                human(h.0),
                human(value - h.0)
            ),
        });
        *level = (*level).max(Level::Hard);
    } else if let Some(s) = soft.filter(|s| value > s.0) {
        v.push(Violation {
            level: Level::Soft,
            scope: scope.into(),
            message: format!(
                "{what} {} exceeds soft limit {} by {}",
                human(value),
                human(s.0),
                human(value - s.0)
            ),
        });
        *level = (*level).max(Level::Soft);
    }
}

pub fn run(
    cfg: &BudgetConfig,
    root: &Path,
    baseline: Option<&Baseline>,
) -> Result<(Report, Baseline)> {
    anyhow::ensure!(
        root.is_dir(),
        "artifact root {} is not a directory",
        root.display()
    );
    let ignore = globset(&cfg.settings.ignore)?;
    let cats: Vec<(GlobSet, GlobSet, &Category)> = cfg
        .categories
        .iter()
        .map(|c| Ok((globset(&c.include)?, globset(&c.exclude)?, c)))
        .collect::<Result<_>>()?;
    let mut files = Vec::new();
    for e in walkdir::WalkDir::new(root).sort_by_file_name() {
        let e = e?;
        if !e.file_type().is_file() {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        if ignore.is_match(&rel) {
            continue;
        }
        let cat = cats
            .iter()
            .find(|(inc, exc, _)| inc.is_match(&rel) && !exc.is_match(&rel))
            .map(|c| c.2);
        let raw = e.metadata()?.len();
        let gzip = match cat.map(|c| c.measure) {
            Some(Measure::Gzip) => Some(gzip_size(e.path())?),
            _ => None,
        };
        files.push(FileEntry {
            category: cat.map_or("uncategorized".into(), |c| c.name.clone()),
            measured: gzip.unwrap_or(raw),
            baseline: baseline.and_then(|b| b.files.get(&rel).copied()),
            path: rel,
            raw,
            gzip,
        });
    }

    let mut violations = Vec::new();
    let mut level = Level::Ok;
    let mut reports = Vec::new();
    let mut names: Vec<(String, Measure, Limits)> = cfg
        .categories
        .iter()
        .map(|c| (c.name.clone(), c.measure, c.limits.clone()))
        .collect();
    names.push((
        "uncategorized".into(),
        Measure::Raw,
        cfg.uncategorized.clone().unwrap_or_default(),
    ));
    for (name, measure, limits) in &names {
        let mine: Vec<&FileEntry> = files.iter().filter(|f| &f.category == name).collect();
        if mine.is_empty() && name == "uncategorized" {
            continue;
        }
        let mut cat_level = Level::Ok;
        let measured: u64 = mine.iter().map(|f| f.measured).sum();
        check(
            &mut cat_level,
            &mut violations,
            name,
            measured,
            limits.soft_limit,
            limits.hard_limit,
            &format!("category '{name}' total"),
        );
        for f in &mine {
            check(
                &mut cat_level,
                &mut violations,
                &f.path,
                f.measured,
                limits.per_file_soft,
                limits.per_file_hard,
                "file",
            );
        }
        let base = baseline.and_then(|b| b.categories.get(name).copied());
        if let (Some(b), Some(maxg)) = (base, cfg.settings.max_growth_pct) {
            if b > 0 {
                let growth = (measured as f64 - b as f64) / b as f64 * 100.0;
                if growth > maxg {
                    violations.push(Violation {
                        level: Level::Soft,
                        scope: name.clone(),
                        message: format!(
                            "category '{name}' grew {growth:.1}% vs baseline (limit {maxg}%)"
                        ),
                    });
                    cat_level = cat_level.max(Level::Soft);
                }
            }
        }
        level = level.max(cat_level);
        reports.push(CategoryReport {
            name: name.clone(),
            measure: *measure,
            files: mine.len(),
            measured,
            raw: mine.iter().map(|f| f.raw).sum(),
            soft_limit: limits.soft_limit.map(|b| b.0),
            hard_limit: limits.hard_limit.map(|b| b.0),
            baseline: base,
            level: cat_level,
        });
    }
    let total: u64 = files.iter().map(|f| f.measured).sum();
    if let Some(t) = &cfg.total {
        check(
            &mut level,
            &mut violations,
            "total",
            total,
            t.soft_limit,
            t.hard_limit,
            "build total",
        );
    }
    let (new_files, removed_files) = match baseline {
        Some(b) => (
            files
                .iter()
                .filter(|f| !b.files.contains_key(&f.path))
                .map(|f| f.path.clone())
                .collect(),
            b.files
                .keys()
                .filter(|k| !files.iter().any(|f| &f.path == *k))
                .cloned()
                .collect(),
        ),
        None => (vec![], vec![]),
    };
    let next_baseline = Baseline {
        total,
        categories: reports
            .iter()
            .map(|c| (c.name.clone(), c.measured))
            .collect(),
        files: files.iter().map(|f| (f.path.clone(), f.measured)).collect(),
    };
    let mut top = files;
    top.sort_by(|a, b| b.measured.cmp(&a.measured).then(a.path.cmp(&b.path)));
    top.truncate(cfg.settings.top);
    violations.sort_by(|a, b| b.level.cmp(&a.level).then(a.scope.cmp(&b.scope)));
    Ok((
        Report {
            root: root.display().to_string(),
            total,
            total_baseline: baseline.map(|b| b.total),
            categories: reports,
            top,
            new_files,
            removed_files,
            violations,
            level,
        },
        next_baseline,
    ))
}

fn delta(now: u64, base: Option<u64>) -> String {
    match base {
        None => "new".into(),
        Some(b) => {
            let d = now as i64 - b as i64;
            let sign = if d >= 0 { "+" } else { "-" };
            let pct = if b > 0 {
                format!(" ({:+.1}%)", d as f64 / b as f64 * 100.0)
            } else {
                String::new()
            };
            format!("{sign}{}{pct}", human(d.unsigned_abs()))
        }
    }
}

fn icon(l: Level) -> &'static str {
    match l {
        Level::Ok => "✅",
        Level::Soft => "⚠️",
        Level::Hard => "❌",
    }
}

pub fn render_text(r: &Report) -> String {
    let mut s = String::new();
    let lim = |v: Option<u64>| v.map_or("-".into(), human);
    s += &format!(
        "{:<16} {:>5} {:>12} {:>12} {:>12} {:>20}  status\n",
        "category", "files", "size", "soft", "hard", "Δ baseline"
    );
    for c in &r.categories {
        s += &format!(
            "{:<16} {:>5} {:>12} {:>12} {:>12} {:>20}  {:?}{}\n",
            c.name,
            c.files,
            human(c.measured),
            lim(c.soft_limit),
            lim(c.hard_limit),
            if r.total_baseline.is_some() {
                delta(c.measured, c.baseline)
            } else {
                "-".into()
            },
            c.level,
            if c.measure == Measure::Gzip {
                " (gzip)"
            } else {
                ""
            }
        );
    }
    s += &format!(
        "{:<16} {:>5} {:>12} {:>12} {:>12} {:>20}  {:?}\n\ntop offenders:\n",
        "TOTAL",
        r.categories.iter().map(|c| c.files).sum::<usize>(),
        human(r.total),
        "",
        "",
        r.total_baseline
            .map_or("-".into(), |b| delta(r.total, Some(b))),
        r.level
    );
    for f in &r.top {
        s += &format!(
            "  {:>12}  {:<14} {}{}\n",
            human(f.measured),
            f.category,
            f.path,
            if r.total_baseline.is_some() {
                format!("  [{}]", delta(f.measured, f.baseline))
            } else {
                String::new()
            }
        );
    }
    if !r.new_files.is_empty() {
        s += &format!("new files: {}\n", r.new_files.join(", "));
    }
    if !r.removed_files.is_empty() {
        s += &format!("removed files: {}\n", r.removed_files.join(", "));
    }
    for v in &r.violations {
        s += &format!(
            "{}: [{}] {}\n",
            if v.level == Level::Hard {
                "HARD"
            } else {
                "SOFT"
            },
            v.scope,
            v.message
        );
    }
    s
}

pub fn render_markdown(r: &Report) -> String {
    let mut s = format!(
        "### {} Bundle budget — total {}",
        icon(r.level),
        human(r.total)
    );
    if let Some(b) = r.total_baseline {
        s += &format!(" ({})", delta(r.total, Some(b)));
    }
    s +=
        "\n\n| category | files | size | soft | hard | Δ | |\n|---|---:|---:|---:|---:|---:|---|\n";
    for c in &r.categories {
        s += &format!(
            "| {}{} | {} | {} | {} | {} | {} | {} |\n",
            c.name,
            if c.measure == Measure::Gzip {
                " (gz)"
            } else {
                ""
            },
            c.files,
            human(c.measured),
            c.soft_limit.map_or("-".into(), human),
            c.hard_limit.map_or("-".into(), human),
            if r.total_baseline.is_some() {
                delta(c.measured, c.baseline)
            } else {
                "-".into()
            },
            icon(c.level)
        );
    }
    if !r.violations.is_empty() {
        s += "\n**Violations**\n\n";
        for v in &r.violations {
            s += &format!("- {} `{}` — {}\n", icon(v.level), v.scope, v.message);
        }
    }
    s += "\n<details><summary>Top files</summary>\n\n";
    for f in &r.top {
        s += &format!("- `{}` {} ({})\n", f.path, human(f.measured), f.category);
    }
    s += "\n</details>\n";
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(ByteSize::parse("8 MiB").unwrap().0, 8 * 1024 * 1024);
        assert_eq!(ByteSize::parse("1.5KB").unwrap().0, 1500);
        assert_eq!(ByteSize::parse("42").unwrap().0, 42);
        assert!(ByteSize::parse("3 parsecs").is_err());
    }

    #[test]
    fn categorizes_and_flags() {
        let dir = std::env::temp_dir().join(format!("bb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/game.wasm"), vec![7u8; 5000]).unwrap();
        std::fs::write(dir.join("pkg/game.js"), "x".repeat(800)).unwrap();
        std::fs::write(dir.join("readme.txt"), "hi").unwrap();
        let cfg: BudgetConfig = toml::from_str(
            r#"
            [[category]]
            name = "wasm"
            include = ["**/*.wasm"]
            soft_limit = 1000
            hard_limit = "4 KiB"
            [[category]]
            name = "js"
            include = ["**/*.js"]
            measure = "gzip"
            hard_limit = 100
            "#,
        )
        .unwrap();
        let (r, base) = run(&cfg, &dir, None).unwrap();
        assert_eq!(r.level, Level::Hard);
        let js = r.categories.iter().find(|c| c.name == "js").unwrap();
        assert!(
            js.measured < 100,
            "800 identical bytes gzip small: {}",
            js.measured
        );
        assert!(r
            .categories
            .iter()
            .any(|c| c.name == "uncategorized" && c.files == 1));
        let (r2, _) = run(&cfg, &dir, Some(&base)).unwrap();
        assert!(r2.new_files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
