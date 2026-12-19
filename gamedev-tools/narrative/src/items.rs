//! Item database validator: ids, rarity stat ranges and budgets, prices,
//! icons, localisation keys and item sets.

use crate::common::{Diag, Locator};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct RarityRule {
    pub stat_min: i64,
    pub stat_max: i64,
    /// Maximum sum of all stats for an item of this rarity.
    pub budget: Option<i64>,
    pub price_min: Option<u64>,
    pub price_max: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub rarity: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub stats: BTreeMap<String, i64>,
    #[serde(default)]
    pub buy: u64,
    #[serde(default)]
    pub sell: u64,
    pub icon: Option<String>,
    pub loc_key: Option<String>,
    pub max_stack: Option<u32>,
    /// Quest items cannot be sold (sell must be 0).
    #[serde(default)]
    pub quest_item: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ItemSet {
    pub id: String,
    pub items: Vec<String>,
    #[serde(default)]
    pub bonus: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ItemDb {
    #[serde(default)]
    pub rarity: BTreeMap<String, RarityRule>,
    #[serde(default, rename = "item")]
    pub items: Vec<Item>,
    #[serde(default, rename = "set")]
    pub sets: Vec<ItemSet>,
}

impl ItemDb {
    pub fn ids(&self) -> HashSet<String> {
        self.items.iter().map(|i| i.id.clone()).collect()
    }
    pub fn by_id(&self) -> HashMap<&str, &Item> {
        self.items.iter().map(|i| (i.id.as_str(), i)).collect()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemSummary {
    pub items: usize,
    pub sets: usize,
    pub by_rarity: BTreeMap<String, usize>,
    pub avg_buy_by_rarity: BTreeMap<String, f64>,
}

/// Flatten a localisation TOML table into dotted keys.
pub fn flatten_loc(v: &toml::Value, prefix: &str, out: &mut HashSet<String>) {
    match v {
        toml::Value::Table(t) => {
            for (k, v) in t {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_loc(v, &key, out);
            }
        }
        _ => {
            out.insert(prefix.to_string());
        }
    }
}

pub struct CheckOpts<'a> {
    pub loc_keys: Option<&'a HashSet<String>>,
    pub asset_root: Option<&'a Path>,
}

pub fn check(db: &ItemDb, opts: &CheckOpts, file: &str, text: &str) -> (ItemSummary, Vec<Diag>) {
    let mut d = Vec::new();
    let loc = Locator::new(text);
    let at = |id: &str| loc.find("id", id);
    let mut seen: HashSet<&str> = HashSet::new();
    let mut by_rarity: BTreeMap<String, usize> = BTreeMap::new();
    let mut price_sum: BTreeMap<String, u64> = BTreeMap::new();
    for it in &db.items {
        let line = at(&it.id);
        let mut err = |code: &str, msg: String| {
            d.push(Diag::error(code, format!("item '{}': {msg}", it.id)).at(file, line))
        };
        if !seen.insert(it.id.as_str()) {
            err("I001", "duplicate id".into());
        }
        if it.id.is_empty()
            || !it
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            err("I002", "id must be non-empty snake_case".into());
        }
        *by_rarity.entry(it.rarity.clone()).or_default() += 1;
        *price_sum.entry(it.rarity.clone()).or_default() += it.buy;
        match db.rarity.get(&it.rarity) {
            None => err("I003", format!("unknown rarity '{}'", it.rarity)),
            Some(rule) => {
                for (stat, v) in &it.stats {
                    if *v < rule.stat_min || *v > rule.stat_max {
                        err(
                            "I004",
                            format!(
                                "stat {stat}={v} outside {} range {}..={}",
                                it.rarity, rule.stat_min, rule.stat_max
                            ),
                        );
                    }
                }
                let sum: i64 = it.stats.values().sum();
                if let Some(b) = rule.budget {
                    if sum > b {
                        err(
                            "I005",
                            format!("stat total {sum} exceeds {} budget {b}", it.rarity),
                        );
                    }
                }
                if !it.quest_item
                    && (rule.price_min.is_some_and(|m| it.buy < m)
                        || rule.price_max.is_some_and(|m| it.buy > m))
                {
                    err(
                        "I006",
                        format!("buy price {} outside {} price band", it.buy, it.rarity),
                    );
                }
            }
        }
        if it.quest_item {
            if it.sell != 0 {
                err("I007", "quest items must not be sellable (sell = 0)".into());
            }
        } else if it.sell >= it.buy && it.buy > 0 {
            err(
                "I008",
                format!(
                    "sell price {} must be lower than buy price {}",
                    it.sell, it.buy
                ),
            );
        }
        match &it.icon {
            None => err("I009", "missing icon".into()),
            Some(icon) => {
                if let Some(root) = opts.asset_root {
                    if !root.join(icon).exists() {
                        err("I010", format!("icon file not found: {icon}"));
                    }
                }
            }
        }
        match &it.loc_key {
            None => err("I011", "missing loc_key".into()),
            Some(k) => {
                if let Some(keys) = opts.loc_keys {
                    if !keys.contains(k) {
                        err("I012", format!("loc key '{k}' not in localisation table"));
                    }
                }
            }
        }
        if it.max_stack == Some(0) {
            err("I013", "max_stack must be >= 1".into());
        }
    }
    let ids = db.ids();
    let mut in_set: HashMap<&str, &str> = HashMap::new();
    for s in &db.sets {
        let line = at(&s.id);
        if s.items.len() < 2 {
            d.push(
                Diag::error("I020", format!("set '{}' needs at least 2 items", s.id))
                    .at(file, line),
            );
        }
        if s.bonus.is_empty() {
            d.push(Diag::warning("I021", format!("set '{}' has no bonus", s.id)).at(file, line));
        }
        for i in &s.items {
            if !ids.contains(i) {
                d.push(
                    Diag::error(
                        "I022",
                        format!("set '{}' references unknown item '{i}'", s.id),
                    )
                    .at(file, line),
                );
            } else if let Some(other) = in_set.insert(i.as_str(), s.id.as_str()) {
                d.push(
                    Diag::warning(
                        "I023",
                        format!("item '{i}' belongs to sets '{other}' and '{}'", s.id),
                    )
                    .at(file, line),
                );
            }
        }
    }
    let avg_buy_by_rarity = by_rarity
        .iter()
        .map(|(r, n)| (r.clone(), price_sum[r] as f64 / *n as f64))
        .collect();
    (
        ItemSummary {
            items: db.items.len(),
            sets: db.sets.len(),
            by_rarity,
            avg_buy_by_rarity,
        },
        d,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(src: &str) -> ItemDb {
        toml::from_str(src).unwrap()
    }

    const RULES: &str = "[rarity.common]\nstat_min = 0\nstat_max = 5\nbudget = 6\n";

    #[test]
    fn valid_db_passes() {
        let src = format!("{RULES}[[item]]\nid = \"rope\"\nrarity = \"common\"\nstats = {{ grip = 3 }}\nbuy = 10\nsell = 3\nicon = \"i.png\"\nloc_key = \"item.rope\"\n");
        let (s, d) = check(
            &db(&src),
            &CheckOpts {
                loc_keys: None,
                asset_root: None,
            },
            "i.toml",
            &src,
        );
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(s.by_rarity["common"], 1);
    }

    #[test]
    fn catches_bad_items_and_sets() {
        let src = format!(
            "{RULES}[[item]]\nid = \"rope\"\nrarity = \"common\"\nstats = {{ a = 9, b = 1 }}\nbuy = 5\nsell = 7\n\n[[item]]\nid = \"rope\"\nrarity = \"mythic\"\nicon = \"x\"\nloc_key = \"nope\"\n\n[[set]]\nid = \"s\"\nitems = [\"rope\", \"ghost\"]\n"
        );
        let keys: HashSet<String> = HashSet::new();
        let (_, d) = check(
            &db(&src),
            &CheckOpts {
                loc_keys: Some(&keys),
                asset_root: None,
            },
            "i.toml",
            &src,
        );
        let codes: HashSet<&str> = d.iter().map(|x| x.code.as_str()).collect();
        for c in [
            "I001", "I003", "I004", "I005", "I008", "I009", "I011", "I012", "I022",
        ] {
            assert!(codes.contains(c), "missing {c}: {d:?}");
        }
        assert_eq!(d[0].line, Some(6));
    }

    #[test]
    fn loc_flattening() {
        let v: toml::Value = toml::from_str("[item.rope]\nname = \"Rope\"\n").unwrap();
        let mut keys = HashSet::new();
        flatten_loc(&v, "", &mut keys);
        assert!(keys.contains("item.rope.name"));
    }
}
