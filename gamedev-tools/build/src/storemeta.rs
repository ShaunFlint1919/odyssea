//! `ship-store-meta`: store metadata and achievements validator.
//!
//! Validates localized store texts (length limits per store, required
//! locales, placeholder text), store icons (dimensions read from PNG
//! headers) and achievements (id uniqueness and charset, localized names,
//! hidden-achievement placeholder descriptions, icon sizes, points cap).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::common::{png_dimensions, read_bytes};

pub type Localized = BTreeMap<String, String>;

#[derive(Debug, Clone, Deserialize)]
pub struct StoreRules {
    pub title_max: usize,
    pub short_description_max: usize,
    pub description_max: usize,
    #[serde(default)]
    pub required_locales: Vec<String>,
    #[serde(default)]
    pub icon_sizes: Vec<String>,
    #[serde(default)]
    pub achievement_icon_size: Option<String>,
    #[serde(default)]
    pub max_achievements: Option<usize>,
    #[serde(default)]
    pub points_cap: Option<u64>,
    #[serde(default)]
    pub require_points: bool,
    #[serde(default = "default_name_max")]
    pub achievement_name_max: usize,
}

fn default_name_max() -> usize {
    64
}

#[derive(Debug, Clone, Deserialize)]
pub struct RulesFile {
    pub store: BTreeMap<String, StoreRules>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Achievement {
    pub id: String,
    #[serde(default)]
    pub name: Localized,
    #[serde(default)]
    pub description: Localized,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub hidden_description: Localized,
    pub points: Option<i64>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StoreMeta {
    pub title: Localized,
    #[serde(default)]
    pub short_description: Localized,
    #[serde(default)]
    pub description: Localized,
    #[serde(default)]
    pub icons: Vec<String>,
    #[serde(default)]
    pub achievements: Vec<Achievement>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Problem {
    pub store: String,
    pub severity: String,
    pub location: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoreReport {
    pub stores: Vec<String>,
    pub achievements: usize,
    pub total_points: i64,
    pub problems: Vec<Problem>,
    pub errors: usize,
    pub warnings: usize,
    pub passed: bool,
}

const PLACEHOLDERS: [&str; 4] = ["lorem ipsum", "todo", "tbd", "placeholder"];

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

struct Ctx<'a> {
    store: &'a str,
    out: Vec<Problem>,
}

impl Ctx<'_> {
    fn push(&mut self, sev: &str, loc: impl Into<String>, msg: impl Into<String>) {
        self.out.push(Problem {
            store: self.store.to_string(),
            severity: sev.into(),
            location: loc.into(),
            message: msg.into(),
        });
    }
    fn error(&mut self, loc: impl Into<String>, msg: impl Into<String>) {
        self.push("error", loc, msg);
    }
    fn warn(&mut self, loc: impl Into<String>, msg: impl Into<String>) {
        self.push("warning", loc, msg);
    }

    fn localized(&mut self, loc: &str, text: &Localized, locales: &[String], max: usize) {
        for l in locales {
            match text.get(l).map(|s| s.trim()) {
                None | Some("") => self.error(format!("{loc}.{l}"), "missing required locale"),
                Some(_) => {}
            }
        }
        for (l, s) in text {
            let n = s.chars().count();
            if n > max {
                self.error(
                    format!("{loc}.{l}"),
                    format!("{n} chars exceeds limit {max}"),
                );
            }
            let lower = s.to_lowercase();
            if let Some(p) = PLACEHOLDERS.iter().find(|p| {
                if p.contains(' ') {
                    lower.contains(**p)
                } else {
                    lower
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|w| w == **p)
                }
            }) {
                self.warn(format!("{loc}.{l}"), format!("placeholder text '{p}'"));
            }
        }
    }
}

/// Reads PNG dimensions of `rel` below `base`, reporting problems.
fn icon_dims(ctx: &mut Ctx, base: &Path, loc: &str, rel: &str) -> Option<(u32, u32)> {
    match read_bytes(base.join(rel)) {
        Err(_) => {
            ctx.error(loc, format!("icon '{rel}' not found"));
            None
        }
        Ok(b) => {
            let d = png_dimensions(&b);
            if d.is_none() {
                ctx.error(loc, format!("icon '{rel}' is not a PNG"));
            }
            d
        }
    }
}

/// Validates metadata against one store's rules.
pub fn check_store(name: &str, rules: &StoreRules, meta: &StoreMeta, base: &Path) -> Vec<Problem> {
    let mut ctx = Ctx {
        store: name,
        out: Vec::new(),
    };
    let locs = &rules.required_locales;
    ctx.localized("title", &meta.title, locs, rules.title_max);
    ctx.localized(
        "short_description",
        &meta.short_description,
        locs,
        rules.short_description_max,
    );
    ctx.localized(
        "description",
        &meta.description,
        locs,
        rules.description_max,
    );

    let mut have = BTreeSet::new();
    for (i, icon) in meta.icons.iter().enumerate() {
        if let Some(d) = icon_dims(&mut ctx, base, &format!("icons[{i}]"), icon) {
            have.insert(d);
        }
    }
    for s in &rules.icon_sizes {
        match parse_size(s) {
            Some(d) if !have.contains(&d) => {
                ctx.error("icons", format!("missing required icon {}x{}", d.0, d.1))
            }
            None => ctx.error("rules", format!("bad icon size '{s}'")),
            _ => {}
        }
    }

    if let Some(max) = rules.max_achievements {
        if meta.achievements.len() > max {
            ctx.error(
                "achievements",
                format!(
                    "{} achievements exceeds limit {max}",
                    meta.achievements.len()
                ),
            );
        }
    }
    let ach_size = rules.achievement_icon_size.as_deref().and_then(parse_size);
    let mut ids = BTreeSet::new();
    let mut total: i64 = 0;
    for a in &meta.achievements {
        let loc = format!("achievements.{}", a.id);
        if !ids.insert(a.id.as_str()) {
            ctx.error(&loc, "duplicate achievement id");
        }
        if a.id.is_empty()
            || !a
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            ctx.error(&loc, "id must be lowercase [a-z0-9_]");
        }
        ctx.localized(
            &format!("{loc}.name"),
            &a.name,
            locs,
            rules.achievement_name_max,
        );
        ctx.localized(
            &format!("{loc}.description"),
            &a.description,
            locs,
            rules.description_max,
        );
        if a.hidden {
            if a.hidden_description.is_empty() {
                ctx.error(
                    &loc,
                    "hidden achievement needs a hidden_description placeholder",
                );
            } else {
                ctx.localized(
                    &format!("{loc}.hidden_description"),
                    &a.hidden_description,
                    locs,
                    rules.description_max,
                );
            }
            for (l, d) in &a.hidden_description {
                if a.description.get(l) == Some(d) {
                    ctx.error(
                        format!("{loc}.hidden_description.{l}"),
                        "hidden description reveals the real description",
                    );
                }
            }
        }
        match a.points {
            Some(p) if p < 0 => ctx.error(&loc, "points must be >= 0"),
            Some(p) => total += p,
            None if rules.require_points => ctx.error(&loc, "points required by this store"),
            None => {}
        }
        match (&a.icon, ach_size) {
            (Some(icon), want) => {
                if let Some(d) = icon_dims(&mut ctx, base, &loc, icon) {
                    if let Some(w) = want {
                        if d != w {
                            ctx.error(
                                &loc,
                                format!("icon is {}x{}, store requires {}x{}", d.0, d.1, w.0, w.1),
                            );
                        }
                    }
                }
            }
            (None, Some(_)) => ctx.error(&loc, "achievement icon required"),
            (None, None) => {}
        }
    }
    if let Some(cap) = rules.points_cap {
        if total > cap as i64 {
            ctx.error(
                "achievements",
                format!("total points {total} exceeds cap {cap}"),
            );
        }
    }
    ctx.out
}

/// Validates metadata against the selected stores (all when empty).
pub fn check(rules: &RulesFile, meta: &StoreMeta, base: &Path, only: &[String]) -> StoreReport {
    let mut problems = Vec::new();
    let mut stores = Vec::new();
    for (name, r) in &rules.store {
        if !only.is_empty() && !only.contains(name) {
            continue;
        }
        stores.push(name.clone());
        problems.extend(check_store(name, r, meta, base));
    }
    problems.sort();
    let errors = problems.iter().filter(|p| p.severity == "error").count();
    StoreReport {
        stores,
        achievements: meta.achievements.len(),
        total_points: meta.achievements.iter().filter_map(|a| a.points).sum(),
        warnings: problems.len() - errors,
        passed: errors == 0,
        errors,
        problems,
    }
}

pub fn render(rep: &StoreReport) -> String {
    let mut s = format!(
        "stores: {} | achievements: {} | points: {}\n",
        rep.stores.join(", "),
        rep.achievements,
        rep.total_points
    );
    for p in &rep.problems {
        s.push_str(&format!(
            "  [{}] {} {}: {}\n",
            p.severity, p.store, p.location, p.message
        ));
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
    use crate::common::{atomic_write, png_header};

    fn rules() -> StoreRules {
        toml::from_str(
            r#"
title_max = 10
short_description_max = 20
description_max = 40
required_locales = ["en", "fr"]
icon_sizes = ["64x64"]
achievement_icon_size = "32x32"
points_cap = 100
require_points = true
"#,
        )
        .unwrap()
    }

    fn loc(en: &str, fr: &str) -> Localized {
        BTreeMap::from([
            ("en".to_string(), en.to_string()),
            ("fr".to_string(), fr.to_string()),
        ])
    }

    fn setup() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gdt-store-{}", std::process::id()));
        atomic_write(dir.join("i64.png"), &png_header(64, 64)).unwrap();
        atomic_write(dir.join("a32.png"), &png_header(32, 32)).unwrap();
        atomic_write(dir.join("a16.png"), &png_header(16, 16)).unwrap();
        dir
    }

    fn ach(id: &str, icon: &str, points: i64) -> Achievement {
        Achievement {
            id: id.into(),
            name: loc("N", "N"),
            description: loc("D", "D"),
            hidden: false,
            hidden_description: Localized::new(),
            points: Some(points),
            icon: Some(icon.into()),
        }
    }

    #[test]
    fn valid_metadata_passes() {
        let dir = setup();
        let meta = StoreMeta {
            title: loc("Game", "Jeu"),
            short_description: loc("Short", "Court"),
            description: loc("Long", "Long"),
            icons: vec!["i64.png".into()],
            achievements: vec![ach("first", "a32.png", 50), ach("second", "a32.png", 50)],
        };
        let p = check_store("s", &rules(), &meta, &dir);
        assert!(p.is_empty(), "{p:?}");
    }

    #[test]
    fn catches_many_problems() {
        let dir = setup();
        let mut hidden = ach("first", "a16.png", 80);
        hidden.hidden = true;
        let meta = StoreMeta {
            title: BTreeMap::from([("en".to_string(), "A very long title indeed".to_string())]),
            short_description: loc("TODO", "x"),
            description: loc("d", "d"),
            icons: vec!["missing.png".into()],
            achievements: vec![hidden, ach("first", "a32.png", 50)],
        };
        let p = check_store("s", &rules(), &meta, &dir);
        let has = |m: &str| p.iter().any(|x| x.message.contains(m));
        assert!(has("exceeds limit 10"));
        assert!(has("missing required locale"));
        assert!(has("placeholder text 'todo'"));
        assert!(has("not found"));
        assert!(has("missing required icon 64x64"));
        assert!(has("duplicate achievement id"));
        assert!(has("hidden_description placeholder"));
        assert!(has("icon is 16x16"));
        assert!(has("total points 130 exceeds cap 100"));
    }
}
