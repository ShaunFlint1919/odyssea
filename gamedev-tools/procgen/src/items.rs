//! Affix-based item generator: weighted bases, rarities, tiered prefix/suffix
//! pools with exclusive groups, stat rolls and computed final stats.

use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Rarity: how many prefixes/suffixes an item of this rarity receives.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Rarity {
    pub name: String,
    pub weight: f64,
    #[serde(default)]
    pub prefixes: usize,
    #[serde(default)]
    pub suffixes: usize,
}

/// Base item type.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Base {
    pub name: String,
    pub slot: String,
    #[serde(default = "one")]
    pub level: u32,
    #[serde(default = "onef")]
    pub weight: f64,
    #[serde(default)]
    pub stats: BTreeMap<String, f64>,
}

/// Affix: `stats` maps a stat to a `[min, max]` roll. Stats named `inc_X`
/// are percentage increases applied to stat `X`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Affix {
    pub name: String,
    pub kind: String,
    pub group: String,
    #[serde(default = "one")]
    pub tier: u32,
    #[serde(default = "one")]
    pub level: u32,
    #[serde(default = "onef")]
    pub weight: f64,
    /// Allowed slots (empty = all).
    #[serde(default)]
    pub slots: Vec<String>,
    pub stats: BTreeMap<String, [f64; 2]>,
}

fn one() -> u32 {
    1
}
fn onef() -> f64 {
    1.0
}

/// Whole item database.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ItemDb {
    pub rarity: Vec<Rarity>,
    pub base: Vec<Base>,
    pub affix: Vec<Affix>,
}

/// A generated item.
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub name: String,
    pub base: String,
    pub rarity: String,
    pub level: u32,
    pub affixes: Vec<String>,
    pub rolls: BTreeMap<String, f64>,
    pub stats: BTreeMap<String, f64>,
    /// Affix slots that could not be filled (pool exhausted).
    pub unfilled: usize,
}

/// Static validation of the database. Returns a list of problems.
pub fn validate(db: &ItemDb) -> Vec<String> {
    let mut p = Vec::new();
    if db.rarity.iter().all(|r| r.weight <= 0.0) {
        p.push("rarity weights sum to zero".into());
    }
    if db.base.iter().all(|b| b.weight <= 0.0) {
        p.push("base weights sum to zero".into());
    }
    let mut names = BTreeSet::new();
    for a in &db.affix {
        if !names.insert(a.name.as_str()) {
            p.push(format!("duplicate affix name '{}'", a.name));
        }
        if a.kind != "prefix" && a.kind != "suffix" {
            p.push(format!(
                "affix '{}' has kind '{}' (expected prefix|suffix)",
                a.name, a.kind
            ));
        }
        if a.weight < 0.0 {
            p.push(format!("affix '{}' has negative weight", a.name));
        }
        for (s, [lo, hi]) in &a.stats {
            if lo > hi {
                p.push(format!("affix '{}' stat '{s}' has min > max", a.name));
            }
        }
        if !a.slots.is_empty() && !a.slots.iter().any(|s| db.base.iter().any(|b| &b.slot == s)) {
            p.push(format!(
                "affix '{}' targets slots with no base items",
                a.name
            ));
        }
    }
    // each base must be able to satisfy each rarity at max level
    for b in &db.base {
        for kind in ["prefix", "suffix"] {
            let groups: BTreeSet<&str> = db
                .affix
                .iter()
                .filter(|a| {
                    a.kind == kind
                        && a.weight > 0.0
                        && (a.slots.is_empty() || a.slots.contains(&b.slot))
                })
                .map(|a| a.group.as_str())
                .collect();
            for r in &db.rarity {
                let need = if kind == "prefix" {
                    r.prefixes
                } else {
                    r.suffixes
                };
                if need > groups.len() {
                    p.push(format!(
                        "rarity '{}' needs {need} {kind}es but base '{}' only has {} {kind} groups",
                        r.name,
                        b.name,
                        groups.len()
                    ));
                }
            }
        }
    }
    p
}

fn roll(rng: &mut Rng, lo: f64, hi: f64) -> f64 {
    if lo.fract() == 0.0 && hi.fract() == 0.0 {
        rng.range_i64(lo as i64, hi as i64) as f64
    } else {
        (rng.range_f64(lo, hi) * 100.0).round() / 100.0
    }
}

/// Generate one item at item level `ilvl`. Returns `None` if no base is eligible.
pub fn generate(db: &ItemDb, ilvl: u32, rng: &mut Rng, scratch: &mut Vec<f64>) -> Option<Item> {
    scratch.clear();
    scratch.extend(
        db.base
            .iter()
            .map(|b| if b.level <= ilvl { b.weight } else { 0.0 }),
    );
    let base = &db.base[rng.weighted(scratch)?];
    scratch.clear();
    scratch.extend(db.rarity.iter().map(|r| r.weight));
    let rarity = &db.rarity[rng.weighted(scratch)?];
    let mut used_groups: Vec<&str> = Vec::new();
    let mut chosen: Vec<&Affix> = Vec::new();
    let mut unfilled = 0;
    for (kind, n) in [("prefix", rarity.prefixes), ("suffix", rarity.suffixes)] {
        for _ in 0..n {
            scratch.clear();
            scratch.extend(db.affix.iter().map(|a| {
                let ok = a.kind == kind
                    && a.level <= ilvl
                    && (a.slots.is_empty() || a.slots.contains(&base.slot))
                    && !used_groups.contains(&a.group.as_str());
                if ok {
                    a.weight
                } else {
                    0.0
                }
            }));
            match rng.weighted(scratch) {
                Some(i) => {
                    used_groups.push(&db.affix[i].group);
                    chosen.push(&db.affix[i]);
                }
                None => unfilled += 1,
            }
        }
    }
    let mut rolls: BTreeMap<String, f64> = BTreeMap::new();
    for a in &chosen {
        for (s, [lo, hi]) in &a.stats {
            *rolls.entry(s.clone()).or_insert(0.0) += roll(rng, *lo, *hi);
        }
    }
    let mut stats = base.stats.clone();
    for (s, v) in &rolls {
        if !s.starts_with("inc_") {
            *stats.entry(s.clone()).or_insert(0.0) += v;
        }
    }
    for (s, v) in &rolls {
        if let Some(target) = s.strip_prefix("inc_") {
            match stats.get_mut(target) {
                Some(t) => *t = ((*t * (1.0 + v / 100.0)) * 100.0).round() / 100.0,
                None => {
                    stats.insert(s.clone(), *v);
                }
            }
        }
    }
    let pre = chosen
        .iter()
        .find(|a| a.kind == "prefix")
        .map(|a| a.name.as_str());
    let suf = chosen
        .iter()
        .find(|a| a.kind == "suffix")
        .map(|a| a.name.as_str());
    let mut name = String::new();
    if let Some(p) = pre {
        name.push_str(p);
        name.push(' ');
    }
    name.push_str(&base.name);
    if let Some(s) = suf {
        name.push(' ');
        name.push_str(s);
    }
    Some(Item {
        name,
        base: base.name.clone(),
        rarity: rarity.name.clone(),
        level: ilvl,
        affixes: chosen.iter().map(|a| a.name.clone()).collect(),
        rolls,
        stats,
        unfilled,
    })
}

/// Aggregate statistics over generated items.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Distribution {
    pub items: usize,
    pub unfilled_items: usize,
    pub rarity: BTreeMap<String, RarityShare>,
    pub base: BTreeMap<String, usize>,
    pub affix: BTreeMap<String, usize>,
    pub stats: BTreeMap<String, StatSummary>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RarityShare {
    pub count: usize,
    pub observed: f64,
    pub expected: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatSummary {
    pub min: f64,
    pub mean: f64,
    pub max: f64,
    pub count: usize,
}

/// Build a distribution report.
pub fn distribution(db: &ItemDb, items: &[Item]) -> Distribution {
    let mut d = Distribution {
        items: items.len(),
        ..Default::default()
    };
    let total_w: f64 = db.rarity.iter().map(|r| r.weight.max(0.0)).sum();
    for r in &db.rarity {
        d.rarity.insert(
            r.name.clone(),
            RarityShare {
                expected: if total_w > 0.0 {
                    r.weight.max(0.0) / total_w
                } else {
                    0.0
                },
                ..Default::default()
            },
        );
    }
    let mut sums: BTreeMap<String, (f64, f64, f64, usize)> = BTreeMap::new();
    for it in items {
        if it.unfilled > 0 {
            d.unfilled_items += 1;
        }
        if let Some(r) = d.rarity.get_mut(&it.rarity) {
            r.count += 1;
        }
        *d.base.entry(it.base.clone()).or_insert(0) += 1;
        for a in &it.affixes {
            *d.affix.entry(a.clone()).or_insert(0) += 1;
        }
        for (s, &v) in &it.stats {
            let e = sums
                .entry(s.clone())
                .or_insert((f64::MAX, 0.0, f64::MIN, 0));
            e.0 = e.0.min(v);
            e.1 += v;
            e.2 = e.2.max(v);
            e.3 += 1;
        }
    }
    for r in d.rarity.values_mut() {
        r.observed = if items.is_empty() {
            0.0
        } else {
            r.count as f64 / items.len() as f64
        };
    }
    for (s, (mn, sum, mx, n)) in sums {
        d.stats.insert(
            s,
            StatSummary {
                min: mn,
                mean: (sum / n as f64 * 100.0).round() / 100.0,
                max: mx,
                count: n,
            },
        );
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> ItemDb {
        toml::from_str(
            r#"
[[rarity]]
name = "magic"
weight = 1
prefixes = 1
suffixes = 1
[[base]]
name = "Club"
slot = "weapon"
stats = { damage = 10 }
[[affix]]
name = "Heavy"
kind = "prefix"
group = "dmg"
stats = { damage = [2, 2] }
[[affix]]
name = "Brutal"
kind = "prefix"
group = "dmg"
tier = 2
level = 5
stats = { damage = [5, 5] }
[[affix]]
name = "of Fury"
kind = "suffix"
group = "inc"
stats = { inc_damage = [50, 50] }
"#,
        )
        .unwrap()
    }

    #[test]
    fn stats_and_groups() {
        let db = db();
        assert!(validate(&db).is_empty(), "{:?}", validate(&db));
        let mut s = Vec::new();
        let it = generate(&db, 1, &mut Rng::new(1), &mut s).unwrap();
        // level 1: only Heavy is eligible
        assert_eq!(it.name, "Heavy Club of Fury");
        assert_eq!(it.stats["damage"], 18.0); // (10 + 2) * 1.5
        for seed in 0..50 {
            let it = generate(&db, 10, &mut Rng::new(seed), &mut s).unwrap();
            assert_eq!(it.affixes.len(), 2, "exclusive group allows one dmg prefix");
        }
    }

    #[test]
    fn validation_catches_problems() {
        let mut db = db();
        db.rarity[0].prefixes = 2;
        db.affix[2].stats.insert("bad".into(), [3.0, 1.0]);
        db.affix[1].name = "Heavy".into();
        let p = validate(&db);
        assert_eq!(p.len(), 3, "{p:?}");
        let d = distribution(&db, &[]);
        assert_eq!(d.items, 0);
    }
}
