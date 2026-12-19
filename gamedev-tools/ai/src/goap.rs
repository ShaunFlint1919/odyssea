//! Goal-Oriented Action Planning: A* over 64-bit world-state bitsets.

use crate::common::{AiError, FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

#[derive(Debug, Deserialize)]
pub struct Domain {
    #[serde(default)]
    pub start: BTreeMap<String, bool>,
    pub actions: Vec<ActionDef>,
    #[serde(default)]
    pub goals: Vec<GoalDef>,
}

#[derive(Debug, Deserialize)]
pub struct ActionDef {
    pub name: String,
    #[serde(default = "one")]
    pub cost: u32,
    #[serde(default)]
    pub pre: BTreeMap<String, bool>,
    #[serde(default)]
    pub effects: BTreeMap<String, bool>,
}

#[derive(Debug, Deserialize)]
pub struct GoalDef {
    pub name: String,
    pub want: BTreeMap<String, bool>,
}

fn one() -> u32 {
    1
}

/// A partial world state: bits in `mask` are constrained to the values in `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cond {
    pub mask: u64,
    pub value: u64,
}

impl Cond {
    #[inline]
    pub fn holds(&self, s: u64) -> bool {
        s & self.mask == self.value
    }
    #[inline]
    pub fn apply(&self, s: u64) -> u64 {
        (s & !self.mask) | self.value
    }
}

pub struct Action {
    pub name: String,
    pub cost: u32,
    pub pre: Cond,
    pub eff: Cond,
}

pub struct Problem {
    pub facts: Vec<String>,
    pub start: u64,
    pub actions: Vec<Action>,
    pub goals: Vec<(String, Cond)>,
}

impl Problem {
    pub fn compile(d: &Domain) -> Result<Problem, AiError> {
        let mut facts: BTreeSet<&str> = d.start.keys().map(|s| s.as_str()).collect();
        for a in &d.actions {
            facts.extend(a.pre.keys().map(|s| s.as_str()));
            facts.extend(a.effects.keys().map(|s| s.as_str()));
        }
        for g in &d.goals {
            facts.extend(g.want.keys().map(|s| s.as_str()));
        }
        if facts.len() > 64 {
            return Err(AiError::Invalid(format!(
                "{} facts; at most 64 are supported",
                facts.len()
            )));
        }
        let facts: Vec<String> = facts.into_iter().map(String::from).collect();
        let cond = |m: &BTreeMap<String, bool>| {
            let mut c = Cond { mask: 0, value: 0 };
            for (k, &v) in m {
                let bit = 1u64 << facts.iter().position(|f| f == k).unwrap_or(0);
                c.mask |= bit;
                if v {
                    c.value |= bit;
                }
            }
            c
        };
        Ok(Problem {
            start: cond(&d.start).value,
            actions: d
                .actions
                .iter()
                .map(|a| Action {
                    name: a.name.clone(),
                    cost: a.cost,
                    pre: cond(&a.pre),
                    eff: cond(&a.effects),
                })
                .collect(),
            goals: d
                .goals
                .iter()
                .map(|g| (g.name.clone(), cond(&g.want)))
                .collect(),
            facts,
        })
    }

    pub fn describe(&self, s: u64) -> Vec<&str> {
        (0..self.facts.len())
            .filter(|&i| s >> i & 1 == 1)
            .map(|i| self.facts[i].as_str())
            .collect()
    }

    /// Lints: zero-cost actions, actions without effects, effects equal to preconditions,
    /// goal facts nothing can ever establish.
    pub fn lint(&self) -> Vec<String> {
        let mut out = Vec::new();
        for a in &self.actions {
            if a.eff.mask == 0 {
                out.push(format!("action {:?} has no effects", a.name));
            } else if a.pre.mask & a.eff.mask == a.eff.mask
                && a.pre.value & a.eff.mask == a.eff.value
            {
                out.push(format!(
                    "action {:?} effects are already implied by its preconditions",
                    a.name
                ));
            }
            if a.cost == 0 {
                out.push(format!(
                    "action {:?} has zero cost (plans may be arbitrary)",
                    a.name
                ));
            }
        }
        for (g, c) in &self.goals {
            for i in 0..self.facts.len() {
                let bit = 1u64 << i;
                if c.mask & bit == 0 {
                    continue;
                }
                let want = c.value & bit;
                let start_ok = self.start & bit == want;
                let settable = self
                    .actions
                    .iter()
                    .any(|a| a.eff.mask & bit != 0 && a.eff.value & bit == want);
                if !start_ok && !settable {
                    out.push(format!(
                        "goal {g:?}: no action makes {} = {}",
                        self.facts[i],
                        want != 0
                    ));
                }
            }
        }
        out
    }
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub goal: String,
    pub found: bool,
    pub cost: u32,
    pub actions: Vec<String>,
    pub expanded: usize,
    pub hit_limit: bool,
}

/// Reusable planner: the closed map and open heap keep their capacity between goals.
pub struct Planner {
    best: FxHashMap<u64, (u32, u64, u32)>,
    open: BinaryHeap<Reverse<(u32, u32, u64)>>,
    pub max_nodes: usize,
}

impl Planner {
    pub fn new(max_nodes: usize) -> Self {
        Planner {
            best: FxHashMap::with_capacity_and_hasher(1024, Default::default()),
            open: BinaryHeap::with_capacity(1024),
            max_nodes,
        }
    }

    pub fn plan(&mut self, p: &Problem, start: u64, goal: Cond, name: &str) -> Plan {
        self.best.clear();
        self.open.clear();
        let min_cost = p.actions.iter().map(|a| a.cost).min().unwrap_or(1);
        let max_eff = p
            .actions
            .iter()
            .map(|a| a.eff.mask.count_ones())
            .max()
            .unwrap_or(1)
            .max(1);
        // Admissible: each action fixes at most `max_eff` facts and costs at least `min_cost`.
        let h = |s: u64| {
            ((s ^ goal.value) & goal.mask)
                .count_ones()
                .div_ceil(max_eff)
                * min_cost
        };
        self.best.insert(start, (0, start, u32::MAX));
        self.open.push(Reverse((h(start), 0, start)));
        let mut expanded = 0;
        let mut hit_limit = false;
        while let Some(Reverse((_, g, s))) = self.open.pop() {
            if self.best.get(&s).is_some_and(|b| b.0 < g) {
                continue;
            }
            if goal.holds(s) {
                let mut actions = Vec::new();
                let mut cur = s;
                while let Some(&(_, prev, ai)) = self.best.get(&cur) {
                    if ai == u32::MAX {
                        break;
                    }
                    actions.push(p.actions[ai as usize].name.clone());
                    cur = prev;
                }
                actions.reverse();
                return Plan {
                    goal: name.into(),
                    found: true,
                    cost: g,
                    actions,
                    expanded,
                    hit_limit,
                };
            }
            expanded += 1;
            if expanded > self.max_nodes {
                hit_limit = true;
                break;
            }
            for (ai, a) in p.actions.iter().enumerate() {
                if !a.pre.holds(s) {
                    continue;
                }
                let ns = a.eff.apply(s);
                if ns == s {
                    continue;
                }
                let ng = g + a.cost;
                if self.best.get(&ns).is_none_or(|b| ng < b.0) {
                    self.best.insert(ns, (ng, s, ai as u32));
                    self.open.push(Reverse((ng + h(ns), ng, ns)));
                }
            }
        }
        Plan {
            goal: name.into(),
            found: false,
            cost: 0,
            actions: Vec::new(),
            expanded,
            hit_limit,
        }
    }

    /// Breadth-first closure of reachable states (bounded); returns actions never applicable.
    pub fn dead_actions(&mut self, p: &Problem) -> Vec<String> {
        let mut seen = FxHashSet::default();
        let mut queue = std::collections::VecDeque::new();
        let mut used = vec![false; p.actions.len()];
        seen.insert(p.start);
        queue.push_back(p.start);
        while let Some(s) = queue.pop_front() {
            if seen.len() > self.max_nodes {
                return Vec::new(); // too large to prove anything
            }
            for (i, a) in p.actions.iter().enumerate() {
                if a.pre.holds(s) {
                    used[i] = true;
                    let ns = a.eff.apply(s);
                    if seen.insert(ns) {
                        queue.push_back(ns);
                    }
                }
            }
        }
        p.actions
            .iter()
            .zip(used)
            .filter(|(_, u)| !u)
            .map(|(a, _)| a.name.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
        start = { has_axe = false, has_wood = false, axe_nearby = true }
        [[actions]]
        name = "get_axe"
        pre = { axe_nearby = true, has_axe = false }
        effects = { has_axe = true }
        [[actions]]
        name = "chop"
        cost = 2
        pre = { has_axe = true }
        effects = { has_wood = true }
        [[actions]]
        name = "gather_by_hand"
        cost = 8
        effects = { has_wood = true }
        [[actions]]
        name = "fly"
        pre = { has_wings = true }
        effects = { at_sky = true }
        [[goals]]
        name = "wood"
        want = { has_wood = true }
        [[goals]]
        name = "sky"
        want = { at_sky = true }
    "#;

    #[test]
    fn finds_cheapest_plan() {
        let d: Domain = toml::from_str(SRC).unwrap();
        let p = Problem::compile(&d).unwrap();
        let mut pl = Planner::new(10_000);
        let plan = pl.plan(&p, p.start, p.goals[0].1, "wood");
        assert!(plan.found);
        assert_eq!(plan.actions, vec!["get_axe", "chop"]);
        assert_eq!(plan.cost, 3);
    }

    #[test]
    fn reports_unreachable_and_dead_actions() {
        let d: Domain = toml::from_str(SRC).unwrap();
        let p = Problem::compile(&d).unwrap();
        let mut pl = Planner::new(10_000);
        assert!(!pl.plan(&p, p.start, p.goals[1].1, "sky").found);
        assert_eq!(pl.dead_actions(&p), vec!["fly".to_string()]);
        assert!(p.lint().iter().all(|l| !l.contains("wood")));
    }

    #[test]
    fn cond_bit_ops() {
        let c = Cond {
            mask: 0b110,
            value: 0b100,
        };
        assert!(c.holds(0b101));
        assert!(!c.holds(0b111));
        assert_eq!(c.apply(0b011), 0b101);
    }
}
