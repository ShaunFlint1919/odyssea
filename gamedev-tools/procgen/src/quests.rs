//! Quest generator: templates with typed slots and constraints are solved by
//! randomised backtracking against a world-facts database; a validator checks
//! quests (generated or hand-written) for broken references.

use crate::rng::Rng;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A world fact: an npc, location, item, monster or anything else.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Entity {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub faction: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub danger: i64,
    #[serde(default = "yes")]
    pub alive: bool,
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct World {
    pub entities: Vec<Entity>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Slot {
    pub name: String,
    pub kind: String,
    #[serde(default, rename = "where")]
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Objective {
    #[serde(rename = "type")]
    pub kind: String,
    pub target: String,
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Template {
    pub id: String,
    #[serde(default = "onef")]
    pub weight: f64,
    pub text: String,
    pub slots: Vec<Slot>,
    pub objective: Objective,
}
fn onef() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TemplateSet {
    pub templates: Vec<Template>,
}

/// A concrete quest.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Quest {
    pub id: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub text: String,
    pub giver: String,
    pub objective: QuestObjective,
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QuestObjective {
    #[serde(rename = "type")]
    pub kind: String,
    pub target: String,
    #[serde(default)]
    pub to: Option<String>,
}

/// Indexed world.
pub struct WorldIndex<'a> {
    pub by_id: HashMap<&'a str, &'a Entity>,
    pub by_kind: BTreeMap<&'a str, Vec<usize>>,
    pub world: &'a World,
}

impl<'a> WorldIndex<'a> {
    pub fn new(world: &'a World) -> Self {
        let mut by_id = HashMap::new();
        let mut by_kind: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, e) in world.entities.iter().enumerate() {
            by_id.insert(e.id.as_str(), e);
            by_kind.entry(e.kind.as_str()).or_default().push(i);
        }
        WorldIndex {
            by_id,
            by_kind,
            world,
        }
    }

    fn loc_of(&self, e: &'a Entity) -> Option<&'a str> {
        if e.kind == "location" {
            Some(&e.id)
        } else {
            e.location.as_deref()
        }
    }

    fn danger_of(&self, e: &Entity) -> i64 {
        if e.kind == "location" {
            return e.danger;
        }
        e.location
            .as_deref()
            .and_then(|l| self.by_id.get(l))
            .map(|l| l.danger)
            .unwrap_or(e.danger)
    }
}

const OPS: &[&str] = &[
    "alive",
    "dead",
    "tag",
    "not_tag",
    "ne",
    "same_loc",
    "not_same_loc",
    "at",
    "faction_eq",
    "faction_ne",
    "min_danger",
    "max_danger",
];
const SLOT_OPS: &[&str] = &[
    "ne",
    "same_loc",
    "not_same_loc",
    "at",
    "faction_eq",
    "faction_ne",
];

fn check_constraint(ix: &WorldIndex, e: &Entity, c: &str, bound: &BTreeMap<&str, &Entity>) -> bool {
    let (op, arg) = c.split_once(':').unwrap_or((c, ""));
    let other = || bound.get(arg).copied();
    match op {
        "alive" => e.alive,
        "dead" => !e.alive,
        "tag" => e.tags.iter().any(|t| t == arg),
        "not_tag" => !e.tags.iter().any(|t| t == arg),
        "ne" => other().is_some_and(|o| o.id != e.id),
        "same_loc" => {
            other().is_some_and(|o| ix.loc_of(o).is_some() && ix.loc_of(o) == ix.loc_of(e))
        }
        "not_same_loc" => other().is_some_and(|o| ix.loc_of(o) != ix.loc_of(e)),
        "at" => other().is_some_and(|o| e.location.as_deref() == Some(o.id.as_str())),
        "faction_eq" => other().is_some_and(|o| o.faction.is_some() && o.faction == e.faction),
        "faction_ne" => other().is_some_and(|o| o.faction != e.faction),
        "min_danger" => arg.parse::<i64>().is_ok_and(|n| ix.danger_of(e) >= n),
        "max_danger" => arg.parse::<i64>().is_ok_and(|n| ix.danger_of(e) <= n),
        _ => false,
    }
}

/// Validate templates (placeholders, constraint syntax, slot ordering).
pub fn validate_templates(set: &TemplateSet) -> Vec<String> {
    let mut p = Vec::new();
    let mut ids = BTreeSet::new();
    for t in &set.templates {
        if !ids.insert(&t.id) {
            p.push(format!("duplicate template id '{}'", t.id));
        }
        let mut seen: Vec<&str> = Vec::new();
        for s in &t.slots {
            for c in &s.constraints {
                let (op, arg) = c.split_once(':').unwrap_or((c, ""));
                if !OPS.contains(&op) {
                    p.push(format!(
                        "template '{}' slot '{}': unknown constraint '{op}'",
                        t.id, s.name
                    ));
                } else if SLOT_OPS.contains(&op) && !seen.contains(&arg) {
                    p.push(format!(
                        "template '{}' slot '{}': '{c}' must reference an earlier slot",
                        t.id, s.name
                    ));
                }
            }
            seen.push(&s.name);
        }
        for slot in std::iter::once(&t.objective.target).chain(t.objective.to.iter()) {
            if !seen.contains(&slot.as_str()) {
                p.push(format!(
                    "template '{}': objective references unknown slot '{slot}'",
                    t.id
                ));
            }
        }
        if !seen.contains(&"giver") {
            p.push(format!("template '{}' has no 'giver' slot", t.id));
        }
        let mut rest = t.text.as_str();
        while let Some(i) = rest.find('{') {
            let Some(j) = rest[i..].find('}') else {
                p.push(format!("template '{}': unclosed '{{' in text", t.id));
                break;
            };
            let ph = &rest[i + 1..i + j];
            let (slot, field) = ph.split_once('.').unwrap_or((ph, "name"));
            if !seen.contains(&slot) {
                p.push(format!(
                    "template '{}': placeholder '{{{ph}}}' names unknown slot",
                    t.id
                ));
            }
            if !["name", "id", "location", "faction"].contains(&field) {
                p.push(format!(
                    "template '{}': placeholder '{{{ph}}}' has unknown field",
                    t.id
                ));
            }
            rest = &rest[i + j + 1..];
        }
    }
    p
}

fn render(ix: &WorldIndex, text: &str, bound: &BTreeMap<&str, &Entity>) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let j = rest[i..].find('}').map(|j| i + j).unwrap_or(rest.len() - 1);
        let ph = &rest[i + 1..j];
        let (slot, field) = ph.split_once('.').unwrap_or((ph, "name"));
        if let Some(e) = bound.get(slot) {
            let name = |e: &Entity| {
                if e.name.is_empty() {
                    e.id.clone()
                } else {
                    e.name.clone()
                }
            };
            out.push_str(&match field {
                "id" => e.id.clone(),
                "faction" => e.faction.clone().unwrap_or_default(),
                "location" => ix
                    .loc_of(e)
                    .and_then(|l| ix.by_id.get(l))
                    .map(|l| name(l))
                    .unwrap_or_default(),
                _ => name(e),
            });
        }
        rest = &rest[(j + 1).min(rest.len())..];
    }
    out.push_str(rest);
    out
}

fn solve<'a>(
    ix: &WorldIndex<'a>,
    t: &Template,
    depth: usize,
    rng: &mut Rng,
    bound: &mut BTreeMap<&'a str, &'a Entity>,
    names: &[&'a str],
    banned: &BTreeSet<String>,
    budget: &mut usize,
) -> bool {
    if depth == t.slots.len() {
        return true;
    }
    let slot = &t.slots[depth];
    let mut cands: Vec<usize> = ix
        .by_kind
        .get(slot.kind.as_str())
        .cloned()
        .unwrap_or_default();
    rng.shuffle(&mut cands);
    for i in cands {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let e = &ix.world.entities[i];
        if slot.name == t.objective.target && banned.contains(&e.id) {
            continue;
        }
        if slot
            .constraints
            .iter()
            .all(|c| check_constraint(ix, e, c, bound))
        {
            bound.insert(names[depth], e);
            if solve(ix, t, depth + 1, rng, bound, names, banned, budget) {
                return true;
            }
            bound.remove(names[depth]);
        }
    }
    false
}

/// Generate `n` quests. With `distinct_targets`, no target is reused.
pub fn generate(
    world: &World,
    set: &TemplateSet,
    n: usize,
    seed: u64,
    distinct_targets: bool,
) -> Result<Vec<Quest>> {
    let ix = WorldIndex::new(world);
    let mut rng = Rng::new(seed);
    let mut banned = BTreeSet::new();
    let mut out = Vec::with_capacity(n);
    let weights: Vec<f64> = set.templates.iter().map(|t| t.weight).collect();
    for qi in 0..n {
        let mut w = weights.clone();
        let mut done = false;
        while let Some(ti) = rng.weighted(&w) {
            let t = &set.templates[ti];
            let names: Vec<&str> = t.slots.iter().map(|s| s.name.as_str()).collect();
            let mut bound = BTreeMap::new();
            let mut budget = 100_000;
            if solve(
                &ix,
                t,
                0,
                &mut rng,
                &mut bound,
                &names,
                &banned,
                &mut budget,
            ) {
                let target = bound[t.objective.target.as_str()].id.clone();
                if distinct_targets {
                    banned.insert(target.clone());
                }
                out.push(Quest {
                    id: format!("q{}", qi + 1),
                    template: t.id.clone(),
                    text: render(&ix, &t.text, &bound),
                    giver: bound.get("giver").map(|e| e.id.clone()).unwrap_or_default(),
                    objective: QuestObjective {
                        kind: t.objective.kind.clone(),
                        target,
                        to: t
                            .objective
                            .to
                            .as_ref()
                            .map(|s| bound[s.as_str()].id.clone()),
                    },
                    bindings: bound
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.id.clone()))
                        .collect(),
                });
                done = true;
                break;
            }
            w[ti] = 0.0;
        }
        if !done {
            return Err(Error::Constraint(format!(
                "no template can be satisfied for quest {} of {n}",
                qi + 1
            )));
        }
    }
    Ok(out)
}

/// Check quests against the world for broken or self-referential references.
pub fn check_quests(world: &World, quests: &[Quest]) -> Vec<String> {
    let ix = WorldIndex::new(world);
    let mut p = Vec::new();
    let mut ids = BTreeSet::new();
    for q in quests {
        let tag = &q.id;
        if !ids.insert(&q.id) {
            p.push(format!("{tag}: duplicate quest id"));
        }
        match ix.by_id.get(q.giver.as_str()) {
            None => p.push(format!("{tag}: giver '{}' does not exist", q.giver)),
            Some(g) if g.kind != "npc" => p.push(format!(
                "{tag}: giver '{}' is a {}, not an npc",
                g.id, g.kind
            )),
            Some(g) if !g.alive => p.push(format!("{tag}: giver '{}' is dead", g.id)),
            _ => {}
        }
        let o = &q.objective;
        if o.target == q.giver {
            p.push(format!(
                "{tag}: giver '{}' is also the objective target",
                q.giver
            ));
        }
        if o.to.as_deref() == Some(o.target.as_str()) {
            p.push(format!(
                "{tag}: target '{}' is delivered to itself",
                o.target
            ));
        }
        if let Some(to) = &o.to {
            if !ix.by_id.contains_key(to.as_str()) {
                p.push(format!("{tag}: recipient '{to}' does not exist"));
            }
        }
        for (slot, id) in &q.bindings {
            if !ix.by_id.contains_key(id.as_str()) {
                p.push(format!("{tag}: binding {slot}='{id}' does not exist"));
            }
        }
        let Some(t) = ix.by_id.get(o.target.as_str()) else {
            p.push(format!("{tag}: target '{}' does not exist", o.target));
            continue;
        };
        if let Some(l) = &t.location {
            if !ix.by_id.contains_key(l.as_str()) {
                p.push(format!(
                    "{tag}: target '{}' is at unknown location '{l}'",
                    t.id
                ));
            }
        }
        match o.kind.as_str() {
            "fetch" | "deliver" if t.kind != "item" => p.push(format!(
                "{tag}: {} target '{}' is not an item",
                o.kind, t.id
            )),
            "kill" | "escort" | "rescue" if !t.alive => p.push(format!(
                "{tag}: {} target '{}' is already dead",
                o.kind, t.id
            )),
            "kill" => {
                if let (Some(g), Some(tf)) = (ix.by_id.get(q.giver.as_str()), &t.faction) {
                    if g.faction.as_ref() == Some(tf) {
                        p.push(format!(
                            "{tag}: giver asks to kill a member of their own faction '{tf}'"
                        ));
                    }
                }
            }
            "visit" if t.kind != "location" => {
                p.push(format!("{tag}: visit target '{}' is not a location", t.id))
            }
            _ => {}
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn world() -> World {
        serde_json::from_value(json!({"entities": [
            {"id": "town", "kind": "location", "name": "Brell"},
            {"id": "cave", "kind": "location", "name": "Murk Cave", "danger": 3},
            {"id": "ona", "kind": "npc", "name": "Ona", "location": "town", "faction": "guild"},
            {"id": "pell", "kind": "npc", "name": "Pell", "location": "town", "faction": "guild", "alive": false},
            {"id": "gem", "kind": "item", "name": "Glowgem", "location": "cave"},
            {"id": "grub", "kind": "monster", "name": "Cave Grub", "location": "cave", "faction": "beasts"}
        ]}))
        .unwrap()
    }

    fn templates() -> TemplateSet {
        serde_json::from_value(json!({"templates": [
            {"id": "fetch", "text": "{giver} of {giver.location} wants the {item} from {item.location}.",
             "slots": [{"name": "giver", "kind": "npc", "where": ["alive"]},
                       {"name": "item", "kind": "item", "where": ["not_same_loc:giver", "min_danger:2"]}],
             "objective": {"type": "fetch", "target": "item", "to": "giver"}}
        ]}))
        .unwrap()
    }

    #[test]
    fn generates_valid_quests() {
        let w = world();
        let t = templates();
        assert!(validate_templates(&t).is_empty());
        let q = generate(&w, &t, 3, 7, false).unwrap();
        assert_eq!(q[0].text, "Ona of Brell wants the Glowgem from Murk Cave.");
        assert!(check_quests(&w, &q).is_empty());
        assert!(
            generate(&w, &t, 2, 7, true).is_err(),
            "only one item exists"
        );
    }

    #[test]
    fn checker_flags_bad_quests() {
        let w = world();
        let q: Vec<Quest> = serde_json::from_value(json!([
            {"id": "a", "giver": "pell", "objective": {"type": "fetch", "target": "crown"}},
            {"id": "b", "giver": "ona", "objective": {"type": "escort", "target": "ona"}}
        ]))
        .unwrap();
        let p = check_quests(&w, &q);
        assert!(p.iter().any(|s| s.contains("dead")));
        assert!(p.iter().any(|s| s.contains("'crown' does not exist")));
        assert!(p.iter().any(|s| s.contains("also the objective target")));
        let mut bad = templates();
        bad.templates[0].slots[1]
            .constraints
            .push("ne:later".into());
        bad.templates[0].text.push_str(" {nobody}");
        assert_eq!(validate_templates(&bad).len(), 2);
    }
}
