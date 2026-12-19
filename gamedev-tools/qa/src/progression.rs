//! Achievement/progression reachability tester.
//!
//! A TOML ruleset defines actions (granting XP, optionally gated by an
//! unlock), a level curve, unlocks (granted by level or achievement) and
//! achievements (level, counter, unlock and achievement prerequisites).
//! A fixed-point analysis finds statically unreachable achievements; a
//! seeded Monte Carlo simulation over player models estimates
//! time-to-unlock distributions.

use crate::common::{percentile, QaError, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
pub struct Rules {
    pub max_level: u32,
    pub level_xp_base: f64,
    #[serde(default = "one")]
    pub level_xp_growth: f64,
    #[serde(default = "default_horizon")]
    pub horizon_minutes: u32,
    #[serde(default, rename = "action")]
    pub actions: Vec<ActionDef>,
    #[serde(default, rename = "unlock")]
    pub unlocks: Vec<UnlockDef>,
    #[serde(default, rename = "achievement")]
    pub achievements: Vec<AchievementDef>,
    #[serde(default, rename = "player_model")]
    pub player_models: Vec<PlayerModel>,
}

fn one() -> f64 {
    1.0
}
fn default_horizon() -> u32 {
    600
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActionDef {
    pub name: String,
    #[serde(default)]
    pub xp: f64,
    #[serde(default)]
    pub requires_unlock: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UnlockDef {
    pub name: String,
    #[serde(default)]
    pub at_level: Option<u32>,
    #[serde(default)]
    pub by_achievement: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AchievementDef {
    pub name: String,
    #[serde(default)]
    pub min_level: u32,
    #[serde(default)]
    pub counters: BTreeMap<String, u64>,
    #[serde(default)]
    pub requires_unlocks: Vec<String>,
    #[serde(default)]
    pub requires_achievements: Vec<String>,
    /// Design target: median minutes to unlock for every player model.
    #[serde(default)]
    pub target_p50_minutes: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerModel {
    pub name: String,
    /// Expected actions per minute.
    pub rates: BTreeMap<String, f64>,
}

pub fn parse_rules(text: &str) -> Result<Rules> {
    let r: Rules = toml::from_str(text).map_err(|e| QaError::Parse(format!("rules: {e}")))?;
    let actions: BTreeSet<&str> = r.actions.iter().map(|a| a.name.as_str()).collect();
    let unlocks: BTreeSet<&str> = r.unlocks.iter().map(|u| u.name.as_str()).collect();
    let achs: BTreeSet<&str> = r.achievements.iter().map(|a| a.name.as_str()).collect();
    let bad = |what: &str, n: &str| Err(QaError::Invalid(format!("unknown {what} '{n}'")));
    for a in &r.actions {
        if let Some(u) = &a.requires_unlock {
            if !unlocks.contains(u.as_str()) {
                return bad("unlock", u);
            }
        }
    }
    for u in &r.unlocks {
        if let Some(a) = &u.by_achievement {
            if !achs.contains(a.as_str()) {
                return bad("achievement", a);
            }
        }
    }
    for a in &r.achievements {
        for c in a.counters.keys() {
            if !actions.contains(c.as_str()) {
                return bad("action", c);
            }
        }
        for u in &a.requires_unlocks {
            if !unlocks.contains(u.as_str()) {
                return bad("unlock", u);
            }
        }
        for x in &a.requires_achievements {
            if !achs.contains(x.as_str()) {
                return bad("achievement", x);
            }
        }
    }
    for m in &r.player_models {
        for k in m.rates.keys() {
            if !actions.contains(k.as_str()) {
                return bad("action", k);
            }
        }
    }
    if r.level_xp_base <= 0.0 || r.max_level == 0 {
        return Err(QaError::Invalid(
            "level_xp_base and max_level must be positive".into(),
        ));
    }
    Ok(r)
}

/// XP needed to reach `level` from level 1.
pub fn xp_for_level(r: &Rules, level: u32) -> f64 {
    (1..level)
        .map(|l| r.level_xp_base * r.level_xp_growth.powi(l as i32 - 1))
        .sum()
}

/// Statically unreachable achievements with a reason, assuming unlimited time
/// and that any available action can be performed.
pub fn static_unreachable(r: &Rules) -> BTreeMap<String, String> {
    let mut unlocked: BTreeSet<String> = BTreeSet::new();
    let mut done: BTreeSet<String> = BTreeSet::new();
    loop {
        let avail: Vec<&ActionDef> = r
            .actions
            .iter()
            .filter(|a| {
                a.requires_unlock
                    .as_ref()
                    .is_none_or(|u| unlocked.contains(u))
            })
            .collect();
        let level = if avail.iter().any(|a| a.xp > 0.0) {
            r.max_level
        } else {
            1
        };
        let mut changed = false;
        for u in &r.unlocks {
            let ok = u.at_level.is_some_and(|l| l <= level)
                || u.by_achievement.as_ref().is_some_and(|a| done.contains(a));
            if ok && unlocked.insert(u.name.clone()) {
                changed = true;
            }
        }
        for a in &r.achievements {
            if done.contains(&a.name) {
                continue;
            }
            let ok = a.min_level <= level
                && a.counters
                    .keys()
                    .all(|c| avail.iter().any(|x| &x.name == c))
                && a.requires_unlocks.iter().all(|u| unlocked.contains(u))
                && a.requires_achievements.iter().all(|x| done.contains(x));
            if ok {
                done.insert(a.name.clone());
                changed = true;
            }
        }
        if !changed {
            let mut out = BTreeMap::new();
            for a in r.achievements.iter().filter(|a| !done.contains(&a.name)) {
                let reason = if a.min_level > r.max_level {
                    format!("min_level {} > max_level {}", a.min_level, r.max_level)
                } else if let Some(c) = a
                    .counters
                    .keys()
                    .find(|c| !avail.iter().any(|x| &x.name == *c))
                {
                    format!("action '{c}' never becomes available")
                } else if let Some(u) = a.requires_unlocks.iter().find(|u| !unlocked.contains(*u)) {
                    format!("unlock '{u}' never granted")
                } else if let Some(x) = a.requires_achievements.iter().find(|x| !done.contains(*x))
                {
                    format!("prerequisite achievement '{x}' unreachable (cycle or chain)")
                } else {
                    format!("level {} not reachable (no XP source)", a.min_level)
                };
                out.insert(a.name.clone(), reason);
            }
            return out;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UnlockStats {
    pub achievement: String,
    pub model: String,
    pub unlock_rate: f64,
    pub p50_minutes: Option<f64>,
    pub p90_minutes: Option<f64>,
    pub over_target: bool,
}

/// Rules resolved to dense indices for the simulation hot loop. Names that
/// appear more than once share one id (the original code keyed its sets and
/// maps by name), so behaviour is identical to the name-keyed version.
struct Compiled<'a> {
    /// canonical action id (counter slot) per action def
    action_id: Vec<usize>,
    /// required unlock id per action def
    action_unlock: Vec<Option<usize>>,
    /// canonical unlock id per unlock def
    unlock_id: Vec<usize>,
    /// granting achievement id per unlock def
    unlock_by: Vec<Option<usize>>,
    /// canonical achievement id per achievement def
    ach_id: Vec<usize>,
    ach_counters: Vec<Vec<(usize, u64)>>,
    ach_unlocks: Vec<Vec<usize>>,
    ach_prereqs: Vec<Vec<usize>>,
    /// canonical achievement names, indexed by id
    ach_names: Vec<&'a str>,
    n_actions: usize,
    n_unlocks: usize,
    /// xp_for_level(level) for level in 0..=max_level
    xp_thresholds: Vec<f64>,
}

fn intern<'a>(names: &mut Vec<&'a str>, n: &'a str) -> usize {
    match names.iter().position(|x| *x == n) {
        Some(i) => i,
        None => {
            names.push(n);
            names.len() - 1
        }
    }
}

impl<'a> Compiled<'a> {
    fn new(r: &'a Rules) -> Self {
        let mut actions: Vec<&str> = Vec::new();
        let mut unlocks: Vec<&str> = Vec::new();
        let mut achs: Vec<&str> = Vec::new();
        let action_id = r
            .actions
            .iter()
            .map(|a| intern(&mut actions, &a.name))
            .collect();
        let unlock_id = r
            .unlocks
            .iter()
            .map(|u| intern(&mut unlocks, &u.name))
            .collect();
        let ach_id = r
            .achievements
            .iter()
            .map(|a| intern(&mut achs, &a.name))
            .collect();
        // parse_rules guarantees every reference resolves; an unknown name
        // gets a fresh id that is never set, which matches a failed lookup.
        let action_unlock = r
            .actions
            .iter()
            .map(|a| {
                a.requires_unlock
                    .as_deref()
                    .map(|u| intern(&mut unlocks, u))
            })
            .collect();
        let unlock_by = r
            .unlocks
            .iter()
            .map(|u| u.by_achievement.as_deref().map(|a| intern(&mut achs, a)))
            .collect();
        let ach_counters = r
            .achievements
            .iter()
            .map(|a| {
                a.counters
                    .iter()
                    .map(|(c, n)| (intern(&mut actions, c), *n))
                    .collect()
            })
            .collect();
        let ach_unlocks = r
            .achievements
            .iter()
            .map(|a| {
                a.requires_unlocks
                    .iter()
                    .map(|u| intern(&mut unlocks, u))
                    .collect()
            })
            .collect();
        let ach_prereqs = r
            .achievements
            .iter()
            .map(|a| {
                a.requires_achievements
                    .iter()
                    .map(|x| intern(&mut achs, x))
                    .collect()
            })
            .collect();
        let xp_thresholds = (0..=r.max_level).map(|l| xp_for_level(r, l)).collect();
        Compiled {
            action_id,
            action_unlock,
            unlock_id,
            unlock_by,
            ach_id,
            ach_counters,
            ach_unlocks,
            ach_prereqs,
            n_actions: actions.len(),
            n_unlocks: unlocks.len(),
            ach_names: achs,
            xp_thresholds,
        }
    }

    /// Simulates one player; writes the unlock minute per achievement id into `done`.
    fn simulate_into(
        &self,
        r: &Rules,
        rates: &[(f64, f64)],
        rng: &mut Rng,
        counters: &mut Vec<u64>,
        unlocked: &mut Vec<bool>,
        done: &mut Vec<Option<u32>>,
    ) {
        let mut xp = 0.0;
        let mut level = 1u32;
        counters.clear();
        counters.resize(self.n_actions, 0);
        unlocked.clear();
        unlocked.resize(self.n_unlocks, false);
        done.clear();
        done.resize(self.ach_names.len(), None);
        for minute in 1..=r.horizon_minutes {
            for (i, a) in r.actions.iter().enumerate() {
                if self.action_unlock[i].is_some_and(|u| !unlocked[u]) {
                    continue;
                }
                let (lambda, l) = rates[i];
                let k = rng.poisson_with_exp(lambda, l);
                counters[self.action_id[i]] += k;
                xp += a.xp * k as f64;
            }
            while level < r.max_level && xp >= self.xp_thresholds[level as usize + 1] {
                level += 1;
            }
            // resolve unlock/achievement chains within the minute
            loop {
                let mut changed = false;
                for (i, u) in r.unlocks.iter().enumerate() {
                    let id = self.unlock_id[i];
                    if !unlocked[id]
                        && (u.at_level.is_some_and(|l| l <= level)
                            || self.unlock_by[i].is_some_and(|a| done[a].is_some()))
                    {
                        unlocked[id] = true;
                        changed = true;
                    }
                }
                for (i, a) in r.achievements.iter().enumerate() {
                    let id = self.ach_id[i];
                    if done[id].is_some() {
                        continue;
                    }
                    let ok = level >= a.min_level
                        && self.ach_counters[i].iter().all(|&(c, n)| counters[c] >= n)
                        && self.ach_unlocks[i].iter().all(|&u| unlocked[u])
                        && self.ach_prereqs[i].iter().all(|&x| done[x].is_some());
                    if ok {
                        done[id] = Some(minute);
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
        }
    }

    /// Per action def: (rate, exp(-rate)) for this player model.
    fn rates(&self, r: &Rules, m: &PlayerModel) -> Vec<(f64, f64)> {
        r.actions
            .iter()
            .map(|a| {
                let lambda = *m.rates.get(&a.name).unwrap_or(&0.0);
                (lambda, (-lambda).exp())
            })
            .collect()
    }
}

/// Simulate one player minute-by-minute; returns unlock minute per achievement.
pub fn simulate_player(r: &Rules, m: &PlayerModel, rng: &mut Rng) -> BTreeMap<String, u32> {
    let c = Compiled::new(r);
    let rates = c.rates(r, m);
    let (mut counters, mut unlocked, mut done) = (Vec::new(), Vec::new(), Vec::new());
    c.simulate_into(r, &rates, rng, &mut counters, &mut unlocked, &mut done);
    done.iter()
        .enumerate()
        .filter_map(|(id, t)| t.map(|t| (c.ach_names[id].to_string(), t)))
        .collect()
}

pub fn simulate(r: &Rules, players: usize, seed: u64) -> Vec<UnlockStats> {
    let c = Compiled::new(r);
    let mut out = Vec::new();
    let (mut counters, mut unlocked, mut done) = (Vec::new(), Vec::new(), Vec::new());
    for (mi, m) in r.player_models.iter().enumerate() {
        let mut rng = Rng::new(seed.wrapping_add(mi as u64 * 0x1000_0001));
        let rates = c.rates(r, m);
        // unlock minutes per achievement id, in player order
        let mut times: Vec<Vec<f64>> = vec![Vec::new(); c.ach_names.len()];
        for _ in 0..players {
            c.simulate_into(r, &rates, &mut rng, &mut counters, &mut unlocked, &mut done);
            for (id, t) in done.iter().enumerate() {
                if let Some(t) = t {
                    times[id].push(f64::from(*t));
                }
            }
        }
        for (i, a) in r.achievements.iter().enumerate() {
            let t = &times[c.ach_id[i]];
            let rate = t.len() as f64 / players.max(1) as f64;
            // percentiles over all players; players who never unlock count as > horizon
            let mut all = t.clone();
            all.resize(players, f64::INFINITY);
            let pct = |p: f64| {
                let v = percentile(&all, p);
                v.is_finite().then_some(v)
            };
            let p50 = pct(50.0);
            let over_target = a
                .target_p50_minutes
                .is_some_and(|tg| p50.is_none_or(|v| v > tg));
            out.push(UnlockStats {
                achievement: a.name.clone(),
                model: m.name.clone(),
                unlock_rate: rate,
                p50_minutes: p50,
                p90_minutes: pct(90.0),
                over_target,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = r#"
max_level = 10
level_xp_base = 100
level_xp_growth = 1.2
horizon_minutes = 300
[[action]]
name = "kill"
xp = 10
[[action]]
name = "fish"
xp = 5
requires_unlock = "rod"
[[unlock]]
name = "rod"
at_level = 3
[[unlock]]
name = "boat"
by_achievement = "angler"
[[achievement]]
name = "first_blood"
counters = { kill = 1 }
target_p50_minutes = 5
[[achievement]]
name = "angler"
counters = { fish = 10 }
[[achievement]]
name = "sailor"
requires_unlocks = ["boat"]
[[achievement]]
name = "godlike"
min_level = 99
[[achievement]]
name = "chicken"
requires_achievements = ["egg"]
[[achievement]]
name = "egg"
requires_achievements = ["chicken"]
[[player_model]]
name = "casual"
rates = { kill = 1.0, fish = 0.5 }
"#;

    #[test]
    fn static_analysis_finds_unreachables() {
        let r = parse_rules(RULES).unwrap();
        let u = static_unreachable(&r);
        let names: Vec<&str> = u.keys().map(|s| s.as_str()).collect();
        assert_eq!(names, vec!["chicken", "egg", "godlike"]);
        assert!(u["godlike"].contains("max_level"));
        assert_eq!(xp_for_level(&r, 1), 0.0);
        assert!((xp_for_level(&r, 3) - 220.0).abs() < 1e-9);
    }

    #[test]
    fn simulation_is_deterministic_and_chains_work() {
        let r = parse_rules(RULES).unwrap();
        let a = simulate(&r, 50, 7);
        let b = simulate(&r, 50, 7);
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        let g = |n: &str| a.iter().find(|s| s.achievement == n).unwrap();
        assert_eq!(g("first_blood").unlock_rate, 1.0);
        assert!(!g("first_blood").over_target);
        assert!(g("sailor").unlock_rate > 0.9);
        assert!(g("sailor").p50_minutes.unwrap() >= g("angler").p50_minutes.unwrap());
        assert_eq!(g("godlike").unlock_rate, 0.0);
    }

    #[test]
    fn unknown_reference_rejected() {
        let bad = "max_level = 5\nlevel_xp_base = 10\n[[achievement]]\nname = \"x\"\ncounters = { nope = 1 }\n";
        assert!(parse_rules(bad).is_err());
    }
}
