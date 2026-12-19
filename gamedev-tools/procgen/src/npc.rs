//! NPC generator: trait vectors biased by role, and hourly daily schedules
//! over locations honouring opening hours and capacities; plus a conflict checker.

use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const HOURS: usize = 24;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Location {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    /// `[open, close)` hours; may wrap past midnight. Absent = always open.
    #[serde(default)]
    pub open: Option<[u32; 2]>,
    #[serde(default = "big")]
    pub capacity: usize,
    /// Trait weights that attract NPCs here in their free time.
    #[serde(default)]
    pub affinity: BTreeMap<String, f64>,
}
fn big() -> usize {
    usize::MAX / 2
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Role {
    pub name: String,
    pub workplace: String,
    pub hours: [u32; 2],
    #[serde(default = "one")]
    pub count: usize,
    #[serde(default)]
    pub bias: BTreeMap<String, f64>,
}
fn one() -> usize {
    1
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Town {
    pub traits: Vec<String>,
    pub location: Vec<Location>,
    pub role: Vec<Role>,
    /// Minimum consecutive hours at home.
    #[serde(default = "seven")]
    pub min_sleep: usize,
}
fn seven() -> usize {
    7
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Npc {
    pub id: String,
    pub name: String,
    pub role: String,
    pub home: String,
    pub traits: BTreeMap<String, f64>,
    pub schedule: Vec<String>,
}

/// True when `h` lies in `[a, b)` (wrapping past midnight when `a > b`).
pub fn in_window(w: [u32; 2], h: u32) -> bool {
    let [a, b] = w;
    if a <= b {
        h >= a && h < b
    } else {
        h >= a || h < b
    }
}

fn is_open(l: &Location, h: u32) -> bool {
    l.open.is_none_or(|w| in_window(w, h))
}

fn make_name(rng: &mut Rng) -> String {
    const ON: &[&str] = &[
        "b", "d", "f", "g", "k", "l", "m", "n", "r", "s", "t", "v", "z", "br", "th", "sk", "dr",
    ];
    const NU: &[&str] = &["a", "e", "i", "o", "u", "ae", "ia", "ou"];
    const CO: &[&str] = &["", "n", "r", "l", "s", "th", "k", "m"];
    let syl = 2 + usize::from(rng.chance(0.3));
    let mut s = String::new();
    for i in 0..syl {
        s.push_str(ON[rng.index(ON.len())]);
        s.push_str(NU[rng.index(NU.len())]);
        if i + 1 == syl || rng.chance(0.3) {
            s.push_str(CO[rng.index(CO.len())]);
        }
    }
    crate::text::capitalize(&s)
}

/// Generate all NPCs for a town. Returns NPCs plus a list of constraint
/// failures the generator could not avoid (empty on success).
pub fn generate(town: &Town, seed: u64) -> (Vec<Npc>, Vec<String>) {
    let mut rng = Rng::new(seed);
    let loc_ix: HashMap<&str, usize> = town
        .location
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id.as_str(), i))
        .collect();
    let homes: Vec<usize> = (0..town.location.len())
        .filter(|&i| town.location[i].kind == "home")
        .collect();
    let mut occ = vec![[0usize; HOURS]; town.location.len()];
    let mut residents = vec![0usize; town.location.len()];
    let mut npcs = Vec::new();
    let mut fails = Vec::new();
    let mut plan: Vec<[Option<usize>; HOURS]> = Vec::new();
    // phase 1: identity, traits, home, sleep, work
    for role in &town.role {
        for _ in 0..role.count {
            let id = format!("npc{}", npcs.len() + 1);
            let mut traits = BTreeMap::new();
            for t in &town.traits {
                let v = 0.5 + 0.18 * rng.normalish() + role.bias.get(t).copied().unwrap_or(0.0);
                traits.insert(t.clone(), (v.clamp(0.0, 1.0) * 100.0).round() / 100.0);
            }
            let free: Vec<usize> = homes
                .iter()
                .copied()
                .filter(|&h| residents[h] < town.location[h].capacity)
                .collect();
            let home = if free.is_empty() {
                fails.push(format!("{id}: no home with free capacity"));
                None
            } else {
                Some(free[rng.index(free.len())])
            };
            let mut day = [None; HOURS];
            if let Some(h) = home {
                residents[h] += 1;
                let owl = traits.get("night_owl").copied().unwrap_or(0.5);
                let pref = (21.0 + owl * 4.0).round() as usize; // 21..25
                let len = (town.min_sleep.max(1) + usize::from(rng.chance(0.5))).min(HOURS);
                // shift the sleep window off the work shift by the smallest offset (0, -1, +1, -2, ...)
                let clear =
                    |b: usize| (0..len).all(|k| !in_window(role.hours, ((b + k) % HOURS) as u32));
                let bed = (0..HOURS)
                    .flat_map(|d| [pref + HOURS - d, pref + d])
                    .find(|&b| clear(b))
                    .unwrap_or(pref);
                for k in 0..len {
                    day[(bed + k) % HOURS] = Some(h);
                }
            }
            match loc_ix.get(role.workplace.as_str()) {
                None => fails.push(format!(
                    "{id}: role '{}' workplace '{}' does not exist",
                    role.name, role.workplace
                )),
                Some(&w) => {
                    let loc = &town.location[w];
                    let (mut closed, mut full) = (Vec::new(), Vec::new());
                    for hh in 0..HOURS as u32 {
                        if in_window(role.hours, hh) && day[hh as usize].is_none() {
                            if !is_open(loc, hh) {
                                closed.push(hh.to_string());
                            } else if occ[w][hh as usize] >= loc.capacity {
                                full.push(hh.to_string());
                            } else {
                                occ[w][hh as usize] += 1;
                                day[hh as usize] = Some(w);
                            }
                        }
                    }
                    if !closed.is_empty() {
                        fails.push(format!(
                            "{id}: workplace '{}' closed during shift hours {}",
                            loc.id,
                            closed.join(",")
                        ));
                    }
                    if !full.is_empty() {
                        fails.push(format!(
                            "{id}: workplace '{}' full during shift hours {}",
                            loc.id,
                            full.join(",")
                        ));
                    }
                }
            }
            npcs.push(Npc {
                id,
                name: make_name(&mut rng),
                role: role.name.clone(),
                home: home
                    .map(|h| town.location[h].id.clone())
                    .unwrap_or_default(),
                traits,
                schedule: Vec::new(),
            });
            plan.push(day);
        }
    }
    // phase 2: leisure, greedy by hour so capacities are shared fairly
    let mut order: Vec<usize> = (0..npcs.len()).collect();
    for hh in 0..HOURS {
        rng.shuffle(&mut order);
        for &n in &order {
            if plan[n][hh].is_some() {
                continue;
            }
            let prev = plan[n][(hh + HOURS - 1) % HOURS];
            let mut best = None;
            let mut best_score = 0.15; // staying home is the baseline
            for (li, l) in town.location.iter().enumerate() {
                if l.kind == "home" || !is_open(l, hh as u32) || occ[li][hh] >= l.capacity {
                    continue;
                }
                let mut s: f64 = l
                    .affinity
                    .iter()
                    .map(|(t, w)| w * npcs[n].traits.get(t).copied().unwrap_or(0.0))
                    .sum();
                if prev == Some(li) {
                    s += 0.25; // avoid hopping every hour
                }
                s += rng.f64() * 0.2;
                if s > best_score {
                    best_score = s;
                    best = Some(li);
                }
            }
            let home = loc_ix.get(npcs[n].home.as_str()).copied();
            plan[n][hh] = best.or(home);
            if let Some(b) = best {
                occ[b][hh] += 1;
            }
        }
    }
    for (n, day) in npcs.iter_mut().zip(&plan) {
        n.schedule = day
            .iter()
            .map(|l| {
                l.map(|i| town.location[i].id.clone())
                    .unwrap_or_else(|| "?".into())
            })
            .collect();
    }
    (npcs, fails)
}

/// Check schedules for conflicts against the town definition.
pub fn check(town: &Town, npcs: &[Npc]) -> Vec<String> {
    let mut p = Vec::new();
    let loc: HashMap<&str, &Location> = town.location.iter().map(|l| (l.id.as_str(), l)).collect();
    let roles: HashMap<&str, &Role> = town.role.iter().map(|r| (r.name.as_str(), r)).collect();
    let mut occ: HashMap<&str, [usize; HOURS]> = HashMap::new();
    for n in npcs {
        if n.schedule.len() != HOURS {
            p.push(format!(
                "{}: schedule has {} slots (expected {HOURS})",
                n.id,
                n.schedule.len()
            ));
            continue;
        }
        match loc.get(n.home.as_str()) {
            Some(h) if h.kind == "home" => {}
            _ => p.push(format!(
                "{}: home '{}' is not a home location",
                n.id, n.home
            )),
        }
        for (h, l) in n.schedule.iter().enumerate() {
            match loc.get(l.as_str()) {
                None => p.push(format!("{} @{h}:00: unknown location '{l}'", n.id)),
                Some(lc) => {
                    if lc.kind == "home" && *l != n.home {
                        p.push(format!("{} @{h}:00: in someone else's home '{l}'", n.id));
                    }
                    if !is_open(lc, h as u32) {
                        p.push(format!("{} @{h}:00: '{l}' is closed", n.id));
                    }
                    occ.entry(lc.id.as_str()).or_insert([0; HOURS])[h] += 1;
                }
            }
        }
        // longest cyclic run at home
        let at_home: Vec<bool> = n.schedule.iter().map(|l| *l == n.home).collect();
        let mut best = 0;
        let mut run = 0;
        for i in 0..HOURS * 2 {
            if at_home[i % HOURS] {
                run += 1;
                best = best.max(run.min(HOURS));
            } else {
                run = 0;
            }
        }
        if best < town.min_sleep {
            p.push(format!(
                "{}: only {best} consecutive hours at home (min_sleep {})",
                n.id, town.min_sleep
            ));
        }
        match roles.get(n.role.as_str()) {
            None => p.push(format!("{}: unknown role '{}'", n.id, n.role)),
            Some(r) => {
                let missed = (0..HOURS as u32)
                    .filter(|&h| {
                        in_window(r.hours, h)
                            && n.schedule[h as usize] != r.workplace
                            && n.schedule[h as usize] != n.home
                    })
                    .count();
                if missed > 0 {
                    p.push(format!(
                        "{}: away from workplace '{}' for {missed} shift hours",
                        n.id, r.workplace
                    ));
                }
            }
        }
    }
    let mut ids: Vec<&&str> = occ.keys().collect();
    ids.sort();
    for id in ids {
        let cap = loc[*id].capacity;
        for (h, &c) in occ[*id].iter().enumerate() {
            if c > cap {
                p.push(format!("'{id}' @{h}:00: {c} NPCs exceed capacity {cap}"));
            }
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn town() -> Town {
        toml::from_str(
            r#"
traits = ["sociability", "piety", "night_owl"]
min_sleep = 7
[[location]]
id = "hut"
kind = "home"
capacity = 4
[[location]]
id = "mill"
open = [6, 18]
capacity = 2
[[location]]
id = "inn"
open = [16, 2]
capacity = 3
affinity = { sociability = 1.0 }
[[role]]
name = "miller"
workplace = "mill"
hours = [7, 15]
count = 2
"#,
        )
        .unwrap()
    }

    #[test]
    fn generated_schedules_pass_checker() {
        let t = town();
        let (npcs, fails) = generate(&t, 3);
        assert!(fails.is_empty(), "{fails:?}");
        assert_eq!(npcs.len(), 2);
        assert!(check(&t, &npcs).is_empty(), "{:?}", check(&t, &npcs));
        assert_eq!(generate(&t, 3).0[0].schedule, npcs[0].schedule);
        assert!(in_window([16, 2], 1) && !in_window([16, 2], 3));
    }

    #[test]
    fn capacity_and_hours_conflicts() {
        let mut t = town();
        t.role[0].count = 3; // mill capacity 2
        let (_, fails) = generate(&t, 1);
        assert!(fails.iter().any(|f| f.contains("full")));
        let (mut npcs, _) = generate(&town(), 1);
        npcs[0].schedule[3] = "mill".into(); // closed at 3:00
        npcs[1].schedule.pop();
        let p = check(&town(), &npcs);
        assert!(p.iter().any(|s| s.contains("closed")));
        assert!(p.iter().any(|s| s.contains("23 slots")));
    }
}
