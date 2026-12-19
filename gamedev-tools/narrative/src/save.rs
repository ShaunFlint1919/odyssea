//! Save-game inspector and differ for JSON saves (flags, inventory, quest states),
//! validated against the quest and item databases.

use crate::common::Diag;
use crate::items::ItemDb;
use crate::quests::QuestDb;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const QUEST_STATES: [&str; 5] = ["locked", "available", "active", "done", "failed"];

fn rank(state: &str) -> Option<usize> {
    QUEST_STATES.iter().position(|s| *s == state)
}

/// Typed, lenient view over a save file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SaveView {
    pub level: Option<i64>,
    pub xp: Option<i64>,
    pub flags: BTreeMap<String, Value>,
    pub inventory: BTreeMap<String, i64>,
    pub quests: BTreeMap<String, String>,
}

pub fn view(v: &Value) -> Result<SaveView, String> {
    let obj = v.as_object().ok_or("save root must be a JSON object")?;
    let mut s = SaveView::default();
    if let Some(p) = obj.get("player") {
        s.level = p.get("level").and_then(Value::as_i64);
        s.xp = p.get("xp").and_then(Value::as_i64);
    }
    if let Some(f) = obj.get("flags") {
        let f = f.as_object().ok_or("'flags' must be an object")?;
        s.flags = f.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    }
    if let Some(inv) = obj.get("inventory") {
        for e in inv.as_array().ok_or("'inventory' must be an array")? {
            let item = e
                .get("item")
                .and_then(Value::as_str)
                .ok_or("inventory entry needs a string 'item'")?;
            let qty = e.get("qty").and_then(Value::as_i64).unwrap_or(1);
            *s.inventory.entry(item.to_string()).or_default() += qty;
        }
    }
    if let Some(q) = obj.get("quests") {
        for (k, v) in q.as_object().ok_or("'quests' must be an object")? {
            s.quests
                .insert(k.clone(), v.as_str().unwrap_or("<non-string>").to_string());
        }
    }
    Ok(s)
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectReport {
    pub level: Option<i64>,
    pub xp: Option<i64>,
    pub flags_set: usize,
    pub items: usize,
    pub total_qty: i64,
    pub quests_by_state: BTreeMap<String, usize>,
}

pub fn inspect(
    s: &SaveView,
    quests: Option<&QuestDb>,
    items: Option<&ItemDb>,
    file: &str,
) -> (InspectReport, Vec<Diag>) {
    let mut d = Vec::new();
    let mut by_state: BTreeMap<String, usize> = BTreeMap::new();
    for (q, st) in &s.quests {
        *by_state.entry(st.clone()).or_default() += 1;
        if rank(st).is_none() {
            d.push(
                Diag::error(
                    "V002",
                    format!(
                        "quest '{q}' has invalid state '{st}' (expected one of {})",
                        QUEST_STATES.join("/")
                    ),
                )
                .at(file, None),
            );
        }
    }
    if let Some(db) = quests {
        let prereqs: HashMap<&str, &Vec<String>> = db
            .quests
            .iter()
            .map(|q| (q.id.as_str(), &q.requires))
            .collect();
        for (q, st) in &s.quests {
            match prereqs.get(q.as_str()) {
                None => d.push(
                    Diag::error(
                        "V001",
                        format!("quest '{q}' no longer exists in the quest database"),
                    )
                    .at(file, None),
                ),
                Some(reqs) if st == "active" || st == "done" => {
                    for r in reqs.iter() {
                        if s.quests.get(r).map(String::as_str) != Some("done") {
                            d.push(
                                Diag::error(
                                    "V003",
                                    format!(
                                        "quest '{q}' is {st} but prerequisite '{r}' is not done"
                                    ),
                                )
                                .at(file, None),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if let (Some(curve), Some(xp), Some(level)) = (&db.curve, s.xp, s.level) {
            let expect = curve.spec.level_for(xp as f64, curve.max_level) as i64;
            if expect != level {
                d.push(Diag::error("V008", format!("player level {level} does not match {xp} XP (curve says level {expect})")).at(file, None));
            }
        }
    }
    for (it, qty) in &s.inventory {
        if *qty <= 0 {
            d.push(
                Diag::error(
                    "V005",
                    format!("item '{it}' has non-positive quantity {qty}"),
                )
                .at(file, None),
            );
        }
    }
    if let Some(db) = items {
        let by = db.by_id();
        for (it, qty) in &s.inventory {
            match by.get(it.as_str()) {
                None => d.push(
                    Diag::error(
                        "V004",
                        format!("inventory references removed/unknown item '{it}'"),
                    )
                    .at(file, None),
                ),
                Some(def) => {
                    if let Some(max) = def.max_stack {
                        if *qty > max as i64 {
                            d.push(
                                Diag::error(
                                    "V006",
                                    format!("item '{it}' qty {qty} exceeds max_stack {max}"),
                                )
                                .at(file, None),
                            );
                        }
                    }
                }
            }
        }
    }
    let report = InspectReport {
        level: s.level,
        xp: s.xp,
        flags_set: s
            .flags
            .values()
            .filter(|v| !matches!(v, Value::Bool(false) | Value::Null))
            .count(),
        items: s.inventory.len(),
        total_qty: s.inventory.values().sum(),
        quests_by_state: by_state,
    };
    (report, d)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "change", rename_all = "lowercase")]
pub enum Change {
    Added {
        path: String,
        new: Value,
    },
    Removed {
        path: String,
        old: Value,
    },
    Changed {
        path: String,
        old: Value,
        new: Value,
    },
}

/// Structural JSON diff. Arrays are compared index by index.
pub fn json_diff(a: &Value, b: &Value, path: &str, out: &mut Vec<Change>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                let p = format!("{path}/{k}");
                match (x.get(k), y.get(k)) {
                    (Some(va), Some(vb)) => json_diff(va, vb, &p, out),
                    (Some(va), None) => out.push(Change::Removed {
                        path: p,
                        old: va.clone(),
                    }),
                    (None, Some(vb)) => out.push(Change::Added {
                        path: p,
                        new: vb.clone(),
                    }),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            for i in 0..x.len().max(y.len()) {
                let p = format!("{path}/{i}");
                match (x.get(i), y.get(i)) {
                    (Some(va), Some(vb)) => json_diff(va, vb, &p, out),
                    (Some(va), None) => out.push(Change::Removed {
                        path: p,
                        old: va.clone(),
                    }),
                    (None, Some(vb)) => out.push(Change::Added {
                        path: p,
                        new: vb.clone(),
                    }),
                    (None, None) => {}
                }
            }
        }
        _ if a != b => out.push(Change::Changed {
            path: path.to_string(),
            old: a.clone(),
            new: b.clone(),
        }),
        _ => {}
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SemanticDiff {
    pub xp_gained: i64,
    pub levels_gained: i64,
    pub items: BTreeMap<String, i64>,
    pub quests: BTreeMap<String, (String, String)>,
    pub flags: BTreeMap<String, (Value, Value)>,
    pub regressions: Vec<String>,
}

pub fn semantic_diff(a: &SaveView, b: &SaveView) -> SemanticDiff {
    let mut items = BTreeMap::new();
    for k in a
        .inventory
        .keys()
        .chain(b.inventory.keys())
        .collect::<BTreeSet<_>>()
    {
        let delta = b.inventory.get(k).unwrap_or(&0) - a.inventory.get(k).unwrap_or(&0);
        if delta != 0 {
            items.insert(k.clone(), delta);
        }
    }
    let mut quests = BTreeMap::new();
    let mut regressions = Vec::new();
    for k in a
        .quests
        .keys()
        .chain(b.quests.keys())
        .collect::<BTreeSet<_>>()
    {
        let old = a.quests.get(k).cloned().unwrap_or_else(|| "absent".into());
        let new = b.quests.get(k).cloned().unwrap_or_else(|| "absent".into());
        if old != new {
            let backwards = match (rank(&old), rank(&new)) {
                (Some(o), Some(n)) => n < o || old == "done",
                (Some(_), None) => true,
                _ => false,
            };
            if backwards {
                regressions.push(format!("quest '{k}' went {old} -> {new}"));
            }
            quests.insert(k.clone(), (old, new));
        }
    }
    let mut flags = BTreeMap::new();
    for k in a
        .flags
        .keys()
        .chain(b.flags.keys())
        .collect::<BTreeSet<_>>()
    {
        let old = a.flags.get(k).cloned().unwrap_or(Value::Null);
        let new = b.flags.get(k).cloned().unwrap_or(Value::Null);
        if old != new {
            if old == Value::Bool(true) && new != Value::Bool(true) {
                regressions.push(format!("flag '{k}' was cleared"));
            }
            flags.insert(k.clone(), (old, new));
        }
    }
    SemanticDiff {
        xp_gained: b.xp.unwrap_or(0) - a.xp.unwrap_or(0),
        levels_gained: b.level.unwrap_or(0) - a.level.unwrap_or(0),
        items,
        quests,
        flags,
        regressions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inspect_finds_stale_references() {
        let save = json!({"player": {"level": 2, "xp": 50}, "inventory": [{"item": "rope", "qty": 3}, {"item": "ghost", "qty": 1}],
                          "quests": {"a": "done", "b": "active", "c": "done", "zz": "weird"}});
        let s = view(&save).unwrap();
        let q: QuestDb = toml::from_str("[curve]\nkind = \"polynomial\"\ncoeffs = [0.0, 100.0]\n[[quest]]\nid = \"a\"\n[[quest]]\nid = \"b\"\nrequires = [\"c\"]\n[[quest]]\nid = \"c\"\nrequires = [\"d\"]\n[[quest]]\nid = \"d\"\n").unwrap();
        let i: ItemDb =
            toml::from_str("[[item]]\nid = \"rope\"\nrarity = \"common\"\nmax_stack = 2\n")
                .unwrap();
        let (r, d) = inspect(&s, Some(&q), Some(&i), "s.json");
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        for c in ["V001", "V002", "V003", "V004", "V006", "V008"] {
            assert!(codes.contains(&c), "missing {c}: {d:?}");
        }
        assert_eq!(r.total_qty, 4);
    }

    #[test]
    fn diffs_structurally_and_semantically() {
        let a = json!({"player": {"xp": 10}, "flags": {"met": true}, "inventory": [{"item": "rope", "qty": 1}], "quests": {"a": "done"}});
        let b = json!({"player": {"xp": 30}, "flags": {"met": false, "new": 1}, "inventory": [{"item": "rope", "qty": 3}], "quests": {"a": "active", "b": "available"}});
        let mut ch = Vec::new();
        json_diff(&a, &b, "", &mut ch);
        assert!(ch.contains(&Change::Changed {
            path: "/player/xp".into(),
            old: json!(10),
            new: json!(30)
        }));
        assert!(ch.contains(&Change::Added {
            path: "/flags/new".into(),
            new: json!(1)
        }));
        let sd = semantic_diff(&view(&a).unwrap(), &view(&b).unwrap());
        assert_eq!(sd.xp_gained, 20);
        assert_eq!(sd.items["rope"], 2);
        assert_eq!(sd.regressions.len(), 2);
    }
}
