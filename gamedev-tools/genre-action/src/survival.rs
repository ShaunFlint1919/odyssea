//! Survival needs simulator.
//!
//! Needs (hunger, thirst, warmth, ...) drain over time, faster at night when
//! configured. When any need is empty, health drains; health 0 is death.
//! Items restore needs; sources yield items (optionally requiring a tool)
//! and recipes craft items. The tool reports time-to-death without action,
//! checks that every need can be restored and every item can be obtained
//! from scratch, and runs a seeded greedy survivor for N days to check the
//! loop is sustainable and not a grind (upkeep share of time).

use crate::common::{GaError, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fixed timestep in hours (6 minutes).
pub const DT_H: f64 = 0.1;

#[derive(Debug, Clone, Deserialize)]
pub struct Need {
    pub name: String,
    pub max: f64,
    pub drain_per_h: f64,
    #[serde(default = "one")]
    pub night_mult: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub name: String,
    #[serde(default)]
    pub restores: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub name: String,
    pub yields: String,
    pub amount_min: u32,
    pub amount_max: u32,
    pub time_h: f64,
    #[serde(default)]
    pub requires: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recipe {
    pub output: String,
    pub inputs: BTreeMap<String, u32>,
    pub time_h: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Scenario {
    pub health: f64,
    pub health_drain_per_h: f64,
    #[serde(default = "night")]
    pub night_start_h: f64,
    #[serde(default = "dawn")]
    pub night_end_h: f64,
    #[serde(default = "upkeep")]
    pub max_upkeep: f64,
    #[serde(default = "thresh")]
    pub act_below: f64,
    pub needs: Vec<Need>,
    pub items: Vec<Item>,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub recipes: Vec<Recipe>,
}

fn night() -> f64 {
    20.0
}
fn dawn() -> f64 {
    6.0
}
fn upkeep() -> f64 {
    0.6
}
fn thresh() -> f64 {
    0.5
}

/// Scenario with names resolved to indices.
pub struct Compiled<'a> {
    pub s: &'a Scenario,
    item_ix: BTreeMap<&'a str, usize>,
    /// restores[item][need]
    restores: Vec<Vec<f64>>,
}

impl<'a> Compiled<'a> {
    pub fn new(s: &'a Scenario) -> Result<Self> {
        let item_ix: BTreeMap<&str, usize> = s
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.name.as_str(), i))
            .collect();
        let need_ix: BTreeMap<&str, usize> = s
            .needs
            .iter()
            .enumerate()
            .map(|(i, n)| (n.name.as_str(), i))
            .collect();
        let item = |n: &str| {
            item_ix
                .get(n)
                .copied()
                .ok_or_else(|| GaError::Invalid(format!("unknown item {n}")))
        };
        let mut restores = vec![vec![0.0; s.needs.len()]; s.items.len()];
        for (i, it) in s.items.iter().enumerate() {
            for (n, v) in &it.restores {
                let ni = need_ix.get(n.as_str()).ok_or_else(|| {
                    GaError::Invalid(format!("item {} restores unknown need {n}", it.name))
                })?;
                restores[i][*ni] = *v;
            }
        }
        for src in &s.sources {
            item(&src.yields)?;
            if let Some(r) = &src.requires {
                item(r)?;
            }
            if src.amount_max < src.amount_min || src.time_h <= 0.0 {
                return Err(GaError::Invalid(format!(
                    "source {}: bad amounts or time",
                    src.name
                )));
            }
        }
        for r in &s.recipes {
            item(&r.output)?;
            for k in r.inputs.keys() {
                item(k)?;
            }
        }
        if s.health <= 0.0 || s.needs.is_empty() {
            return Err(GaError::Invalid(
                "need health > 0 and at least one need".into(),
            ));
        }
        Ok(Compiled {
            s,
            item_ix,
            restores,
        })
    }

    fn is_night(&self, t: f64) -> bool {
        let h = t % 24.0;
        if self.s.night_start_h > self.s.night_end_h {
            h >= self.s.night_start_h || h < self.s.night_end_h
        } else {
            h >= self.s.night_start_h && h < self.s.night_end_h
        }
    }

    /// Advance needs and health by one step. Returns false on death.
    fn tick(&self, t: f64, needs: &mut [f64], health: &mut f64) -> bool {
        let night = self.is_night(t);
        let mut empty = 0;
        for (v, n) in needs.iter_mut().zip(&self.s.needs) {
            let mult = if night { n.night_mult } else { 1.0 };
            *v = (*v - n.drain_per_h * mult * DT_H).max(0.0);
            if *v <= 0.0 {
                empty += 1;
            }
        }
        *health -= self.s.health_drain_per_h * empty as f64 * DT_H;
        *health > 0.0
    }

    /// Hours until death when doing nothing, and the first need to run out.
    pub fn time_to_death(&self) -> (f64, String) {
        let mut needs: Vec<f64> = self.s.needs.iter().map(|n| n.max).collect();
        let mut health = self.s.health;
        let mut first: Option<usize> = None;
        let mut t = 0.0;
        for _ in 0..1_000_000 {
            if !self.tick(t, &mut needs, &mut health) {
                break;
            }
            if first.is_none() {
                first = needs.iter().position(|&v| v <= 0.0);
            }
            t += DT_H;
        }
        (
            t,
            first
                .map(|i| self.s.needs[i].name.clone())
                .unwrap_or_default(),
        )
    }

    /// Items obtainable from an empty inventory (fixpoint over sources/recipes).
    pub fn obtainable(&self) -> Vec<bool> {
        let mut ok = vec![false; self.s.items.len()];
        loop {
            let mut changed = false;
            for src in &self.s.sources {
                let y = self.item_ix[src.yields.as_str()];
                let tool_ok = src
                    .requires
                    .as_ref()
                    .is_none_or(|r| ok[self.item_ix[r.as_str()]]);
                if !ok[y] && tool_ok && src.amount_max > 0 {
                    ok[y] = true;
                    changed = true;
                }
            }
            for r in &self.s.recipes {
                let o = self.item_ix[r.output.as_str()];
                if !ok[o] && r.inputs.keys().all(|k| ok[self.item_ix[k.as_str()]]) {
                    ok[o] = true;
                    changed = true;
                }
            }
            if !changed {
                return ok;
            }
        }
    }

    /// Choose the next action that makes progress towards obtaining `item`.
    fn plan(&self, item: usize, inv: &[u32], depth: u32) -> Option<Action> {
        if depth > 8 {
            return None;
        }
        let name = self.s.items[item].name.as_str();
        for (si, src) in self
            .s
            .sources
            .iter()
            .enumerate()
            .filter(|(_, s)| s.yields == name)
        {
            match &src.requires {
                Some(r) if inv[self.item_ix[r.as_str()]] == 0 => {
                    if let Some(a) = self.plan(self.item_ix[r.as_str()], inv, depth + 1) {
                        return Some(a);
                    }
                }
                _ => return Some(Action::Gather(si)),
            }
        }
        for (ri, r) in self
            .s
            .recipes
            .iter()
            .enumerate()
            .filter(|(_, r)| r.output == name)
        {
            let missing = r
                .inputs
                .iter()
                .find(|(k, &n)| inv[self.item_ix[k.as_str()]] < n);
            match missing {
                None => return Some(Action::Craft(ri)),
                Some((k, _)) => {
                    if let Some(a) = self.plan(self.item_ix[k.as_str()], inv, depth + 1) {
                        return Some(a);
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Gather(usize),
    Craft(usize),
}

#[derive(Debug, Clone, Serialize)]
pub struct SurvivalReport {
    pub time_to_death_h: f64,
    pub first_depleted: String,
    pub unobtainable_items: Vec<String>,
    pub unrestorable_needs: Vec<String>,
    pub survived: bool,
    pub died_at_h: Option<f64>,
    pub days: u32,
    pub upkeep_share: f64,
    pub min_need_ratio: BTreeMap<String, f64>,
    pub problems: Vec<String>,
}

pub fn analyze(s: &Scenario, days: u32, seed: u64) -> Result<SurvivalReport> {
    let c = Compiled::new(s)?;
    let (ttd, first) = c.time_to_death();
    let ok = c.obtainable();
    let unobtainable: Vec<String> = s
        .items
        .iter()
        .zip(&ok)
        .filter(|(_, &o)| !o)
        .map(|(i, _)| i.name.clone())
        .collect();
    let unrestorable: Vec<String> = (0..s.needs.len())
        .filter(|&n| !(0..s.items.len()).any(|i| ok[i] && c.restores[i][n] > 0.0))
        .map(|n| s.needs[n].name.clone())
        .collect();

    let restorable: Vec<bool> = (0..s.needs.len())
        .map(|n| !unrestorable.contains(&s.needs[n].name))
        .collect();

    // Greedy survivor simulation.
    let mut rng = Rng::new(seed);
    let mut needs: Vec<f64> = s.needs.iter().map(|n| n.max).collect();
    let mut min_ratio = vec![1.0f64; s.needs.len()];
    let mut inv = vec![0u32; s.items.len()];
    let mut health = s.health;
    let (mut t, mut busy_until, mut busy_total) = (0.0f64, 0.0f64, 0.0f64);
    let mut pending: Option<Action> = None;
    let mut died = None;
    let end = days as f64 * 24.0;
    while t < end {
        if !c.tick(t, &mut needs, &mut health) {
            died = Some((t * 10.0).round() / 10.0);
            break;
        }
        for (i, v) in needs.iter().enumerate() {
            min_ratio[i] = min_ratio[i].min(*v / s.needs[i].max);
        }
        if t + 1e-9 >= busy_until {
            if let Some(a) = pending.take() {
                match a {
                    Action::Gather(si) => {
                        let src = &s.sources[si];
                        let amt = src.amount_min
                            + rng.below((src.amount_max - src.amount_min + 1) as u64) as u32;
                        inv[c.item_ix[src.yields.as_str()]] += amt;
                    }
                    Action::Craft(ri) => {
                        let r = &s.recipes[ri];
                        for (k, n) in &r.inputs {
                            inv[c.item_ix[k.as_str()]] -= n;
                        }
                        inv[c.item_ix[r.output.as_str()]] += 1;
                    }
                }
            }
            // Most urgent restorable need below the action threshold.
            let urgent = (0..needs.len())
                .filter(|&i| restorable[i] && needs[i] / s.needs[i].max < s.act_below)
                .min_by(|&a, &b| {
                    (needs[a] / s.needs[a].max).total_cmp(&(needs[b] / s.needs[b].max))
                });
            if let Some(n) = urgent {
                // Eat/drink the best item already held (instant).
                let best = (0..inv.len())
                    .filter(|&i| inv[i] > 0 && c.restores[i][n] > 0.0)
                    .max_by(|&a, &b| c.restores[a][n].total_cmp(&c.restores[b][n]));
                if let Some(i) = best {
                    inv[i] -= 1;
                    for (k, v) in needs.iter_mut().enumerate() {
                        *v = (*v + c.restores[i][k]).min(s.needs[k].max);
                    }
                } else {
                    let target = (0..s.items.len())
                        .filter(|&i| ok[i] && c.restores[i][n] > 0.0)
                        .max_by(|&a, &b| c.restores[a][n].total_cmp(&c.restores[b][n]));
                    if let Some(a) = target.and_then(|i| c.plan(i, &inv, 0)) {
                        let dur = match a {
                            Action::Gather(si) => s.sources[si].time_h,
                            Action::Craft(ri) => s.recipes[ri].time_h,
                        };
                        busy_until = t + dur;
                        busy_total += dur;
                        pending = Some(a);
                    }
                }
            }
        }
        t += DT_H;
    }
    let upkeep_share = busy_total / t.max(DT_H);
    let mut problems = Vec::new();
    for i in &unobtainable {
        problems.push(format!("item {i} can never be obtained"));
    }
    for n in &unrestorable {
        problems.push(format!("need {n} has no obtainable restoring item"));
    }
    if let Some(d) = died {
        problems.push(format!("greedy survivor died at hour {d}"));
    }
    if upkeep_share > s.max_upkeep {
        problems.push(format!(
            "upkeep takes {:.0}% of time (limit {:.0}%)",
            upkeep_share * 100.0,
            s.max_upkeep * 100.0
        ));
    }
    Ok(SurvivalReport {
        time_to_death_h: (ttd * 10.0).round() / 10.0,
        first_depleted: first,
        unobtainable_items: unobtainable,
        unrestorable_needs: unrestorable,
        survived: died.is_none(),
        died_at_h: died,
        days,
        upkeep_share,
        min_need_ratio: s
            .needs
            .iter()
            .map(|n| n.name.clone())
            .zip(min_ratio)
            .collect(),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario(berry_time: f64) -> Scenario {
        let text = format!(
            r#"
health = 100.0
health_drain_per_h = 10.0
needs = [{{ name = "hunger", max = 100.0, drain_per_h = 4.0 }}, {{ name = "thirst", max = 100.0, drain_per_h = 6.0 }}]
items = [{{ name = "berry", restores = {{ hunger = 15.0 }} }}, {{ name = "water", restores = {{ thirst = 40.0 }} }}, {{ name = "flask" }}, {{ name = "reed" }}]
sources = [
  {{ name = "bush", yields = "berry", amount_min = 1, amount_max = 3, time_h = {berry_time} }},
  {{ name = "stream", yields = "water", amount_min = 1, amount_max = 1, time_h = 0.5, requires = "flask" }},
  {{ name = "marsh", yields = "reed", amount_min = 1, amount_max = 2, time_h = 0.5 }},
]
recipes = [{{ output = "flask", inputs = {{ reed = 3 }}, time_h = 1.0 }}]
"#
        );
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn time_to_death_closed_form() {
        let s = scenario(0.5);
        let c = Compiled::new(&s).unwrap();
        let (t, first) = c.time_to_death();
        // thirst empties at 16.7h, hunger at 25h; health 100 at 10/h then 20/h.
        assert_eq!(first, "thirst");
        let expected =
            100.0 / 6.0 + (25.0 - 100.0 / 6.0) + (100.0 - 10.0 * (25.0 - 100.0 / 6.0)) / 20.0;
        assert!((t - expected).abs() < 0.3, "{t} vs {expected}");
    }

    #[test]
    fn crafting_chain_sustains() {
        let r = analyze(&scenario(0.5), 5, 1).unwrap();
        assert!(r.survived, "{:?}", r.problems);
        assert!(r.unobtainable_items.is_empty());
        assert!(r.upkeep_share < 0.6);
    }

    #[test]
    fn slow_food_is_a_grind_or_death() {
        let r = analyze(&scenario(6.0), 5, 1).unwrap();
        assert!(!r.problems.is_empty());
    }
}
