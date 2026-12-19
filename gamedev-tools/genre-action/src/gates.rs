//! Metroidvania ability-gate validator.
//!
//! A world is a graph of rooms. Edges may require abilities (all of them) and
//! may be one-way. Edges can also name a "trick" that lets skilled players
//! bypass the requirement. The validator runs a progression fixpoint
//! ("spheres"), checks completability, detects softlocks, finds which
//! abilities are strictly required, compares trick-enabled progression to
//! detect sequence breaks and plans a greedy collection route to measure
//! backtracking.

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

#[derive(Debug, Clone, Deserialize)]
pub struct Room {
    pub name: String,
    #[serde(default)]
    pub pickups: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub oneway: bool,
    #[serde(default)]
    pub trick: Option<String>,
    #[serde(default = "one")]
    pub cost: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct World {
    pub start: String,
    pub goal: String,
    pub rooms: Vec<Room>,
    pub edges: Vec<Edge>,
}

/// Adjacency entry: (to, required ability mask, trick, cost).
pub type Adj = (usize, u64, Option<String>, u32);

/// Compiled graph with abilities as bit masks.
#[derive(Debug, Clone)]
pub struct Graph {
    pub names: Vec<String>,
    pub abilities: Vec<String>,
    pub pickups: Vec<u64>,
    /// adjacency: (to, required mask, trick, cost)
    pub adj: Vec<Vec<Adj>>,
    pub start: usize,
    pub goal: usize,
}

impl Graph {
    pub fn compile(w: &World) -> Result<Graph> {
        let mut idx = HashMap::new();
        for (i, r) in w.rooms.iter().enumerate() {
            if idx.insert(r.name.clone(), i).is_some() {
                return Err(GaError::Invalid(format!("duplicate room {}", r.name)));
            }
        }
        let mut abilities: Vec<String> = Vec::new();
        let bit = |a: &str, abilities: &mut Vec<String>| -> Result<u64> {
            let pos = match abilities.iter().position(|x| x == a) {
                Some(p) => p,
                None => {
                    abilities.push(a.to_string());
                    abilities.len() - 1
                }
            };
            if pos >= 64 {
                return Err(GaError::Invalid("more than 64 abilities".into()));
            }
            Ok(1u64 << pos)
        };
        let mut pickups = vec![0u64; w.rooms.len()];
        for (i, r) in w.rooms.iter().enumerate() {
            for p in &r.pickups {
                pickups[i] |= bit(p, &mut abilities)?;
            }
        }
        let look = |n: &str| {
            idx.get(n)
                .copied()
                .ok_or_else(|| GaError::Invalid(format!("unknown room {n}")))
        };
        let mut adj = vec![Vec::new(); w.rooms.len()];
        for e in &w.edges {
            let (a, b) = (look(&e.from)?, look(&e.to)?);
            let mut mask = 0;
            for r in &e.requires {
                mask |= bit(r, &mut abilities)?;
            }
            adj[a].push((b, mask, e.trick.clone(), e.cost));
            if !e.oneway {
                adj[b].push((a, mask, e.trick.clone(), e.cost));
            }
        }
        Ok(Graph {
            names: w.rooms.iter().map(|r| r.name.clone()).collect(),
            abilities,
            pickups,
            adj,
            start: look(&w.start)?,
            goal: look(&w.goal)?,
        })
    }

    fn passable(&self, mask: u64, trick: &Option<String>, have: u64, tricks: &[String]) -> bool {
        mask & have == mask || trick.as_ref().is_some_and(|t| tricks.contains(t))
    }

    /// Rooms reachable from `from` with ability set `have`.
    pub fn reach(&self, from: usize, have: u64, tricks: &[String]) -> Vec<bool> {
        let mut seen = vec![false; self.names.len()];
        let mut stack = vec![from];
        seen[from] = true;
        while let Some(u) = stack.pop() {
            for (v, m, t, _) in &self.adj[u] {
                if !seen[*v] && self.passable(*m, t, have, tricks) {
                    seen[*v] = true;
                    stack.push(*v);
                }
            }
        }
        seen
    }

    /// Progression fixpoint from a room: (final abilities, sphere of each ability).
    pub fn progress(
        &self,
        from: usize,
        have0: u64,
        tricks: &[String],
        banned: u64,
    ) -> (u64, Vec<Option<usize>>) {
        let mut have = have0;
        let mut sphere = vec![None; self.abilities.len()];
        for s in 0.. {
            let seen = self.reach(from, have, tricks);
            let mut gained = 0u64;
            for (i, &ok) in seen.iter().enumerate() {
                if ok {
                    gained |= self.pickups[i] & !have & !banned;
                }
            }
            if gained == 0 {
                break;
            }
            for (b, slot) in sphere.iter_mut().enumerate() {
                if gained >> b & 1 == 1 {
                    *slot = Some(s);
                }
            }
            have |= gained;
        }
        (have, sphere)
    }

    /// Dijkstra distances by edge cost.
    pub fn dist(&self, from: usize, have: u64, tricks: &[String]) -> Vec<u32> {
        let mut d = vec![u32::MAX; self.names.len()];
        let mut pq = BinaryHeap::new();
        d[from] = 0;
        pq.push(Reverse((0u32, from)));
        while let Some(Reverse((du, u))) = pq.pop() {
            if du > d[u] {
                continue;
            }
            for (v, m, t, c) in &self.adj[u] {
                if self.passable(*m, t, have, tricks) && du + c < d[*v] {
                    d[*v] = du + c;
                    pq.push(Reverse((du + c, *v)));
                }
            }
        }
        d
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Leg {
    pub from: String,
    pub to: String,
    pub collects: Vec<String>,
    pub distance: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct GateReport {
    pub completable: bool,
    pub ability_spheres: BTreeMap<String, Option<usize>>,
    pub required_abilities: Vec<String>,
    pub unobtainable_abilities: Vec<String>,
    pub softlock_rooms: Vec<String>,
    pub sequence_breaks: Vec<String>,
    pub route: Vec<Leg>,
    pub route_length: u32,
    pub max_leg: u32,
}

fn mask_names(g: &Graph, m: u64) -> Vec<String> {
    (0..g.abilities.len())
        .filter(|b| m >> b & 1 == 1)
        .map(|b| g.abilities[b].clone())
        .collect()
}

pub fn analyze(g: &Graph, tricks: &[String]) -> GateReport {
    let (have, sphere) = g.progress(g.start, 0, tricks, 0);
    let completable = g.reach(g.start, have, tricks)[g.goal];

    // Required abilities: banning one makes the goal unreachable.
    let mut required = Vec::new();
    for (b, sph) in sphere.iter().enumerate() {
        let banned = 1u64 << b;
        let (h, _) = g.progress(g.start, 0, tricks, banned);
        if completable && !g.reach(g.start, h, tricks)[g.goal] {
            required.push((sph.unwrap_or(usize::MAX), g.abilities[b].clone()));
        }
    }
    required.sort();

    // Softlocks: rooms reachable at some sphere from which neither the start
    // nor the goal can be reached, even after collecting what is there.
    let mut softlocks = Vec::new();
    let mut cur = 0u64;
    let mut checked = vec![false; g.names.len()];
    loop {
        let seen = g.reach(g.start, cur, tricks);
        for (r, &ok) in seen.iter().enumerate() {
            if ok && !checked[r] {
                checked[r] = true;
                let (h, _) = g.progress(r, cur, tricks, 0);
                let back = g.reach(r, h, tricks);
                if !back[g.start] && !back[g.goal] {
                    softlocks.push(g.names[r].clone());
                }
            }
        }
        let mut gained = 0;
        for (r, &ok) in seen.iter().enumerate() {
            if ok {
                gained |= g.pickups[r] & !cur;
            }
        }
        if gained == 0 {
            break;
        }
        cur |= gained;
    }

    // Sequence breaks: abilities obtained in an earlier sphere thanks to tricks.
    let mut breaks = Vec::new();
    if !tricks.is_empty() {
        let (_, base) = g.progress(g.start, 0, &[], 0);
        for b in 0..g.abilities.len() {
            match (base[b], sphere[b]) {
                (Some(x), Some(y)) if y < x => {
                    breaks.push(format!("{} sphere {x} -> {y}", g.abilities[b]))
                }
                (None, Some(y)) => {
                    breaks.push(format!("{} unobtainable -> sphere {y}", g.abilities[b]))
                }
                _ => {}
            }
        }
        if completable && !g.reach(g.start, g.progress(g.start, 0, &[], 0).0, &[])[g.goal] {
            breaks.push("goal only reachable with tricks".into());
        }
    }

    // Greedy route: walk to the nearest room with an uncollected pickup.
    let mut route = Vec::new();
    let mut pos = g.start;
    let mut got = g.pickups[pos];
    loop {
        let d = g.dist(pos, got, tricks);
        let next = (0..g.names.len())
            .filter(|&r| d[r] != u32::MAX && g.pickups[r] & !got != 0)
            .min_by_key(|&r| (d[r], r));
        let Some(r) = next else { break };
        route.push(Leg {
            from: g.names[pos].clone(),
            to: g.names[r].clone(),
            collects: mask_names(g, g.pickups[r] & !got),
            distance: d[r],
        });
        got |= g.pickups[r];
        pos = r;
    }
    if completable {
        let d = g.dist(pos, got, tricks);
        route.push(Leg {
            from: g.names[pos].clone(),
            to: g.names[g.goal].clone(),
            collects: vec![],
            distance: d[g.goal],
        });
    }
    let route_length = route.iter().map(|l| l.distance).sum();
    let max_leg = route.iter().map(|l| l.distance).max().unwrap_or(0);

    GateReport {
        completable,
        ability_spheres: g
            .abilities
            .iter()
            .cloned()
            .zip(sphere.iter().copied())
            .collect(),
        required_abilities: required.into_iter().map(|(_, n)| n).collect(),
        unobtainable_abilities: mask_names(g, !have & ((1u64 << g.abilities.len()) - 1)),
        softlock_rooms: softlocks,
        sequence_breaks: breaks,
        route,
        route_length,
        max_leg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(extra: &str) -> Graph {
        let text = format!(
            r#"
start = "a"
goal = "d"
[[rooms]]
name = "a"
[[rooms]]
name = "b"
pickups = ["hook"]
[[rooms]]
name = "c"
pickups = ["dash"]
[[rooms]]
name = "d"
[[edges]]
from = "a"
to = "b"
[[edges]]
from = "a"
to = "c"
requires = ["hook"]
[[edges]]
from = "c"
to = "d"
requires = ["dash"]
trick = "wallclip"
{extra}
"#
        );
        Graph::compile(&toml::from_str(&text).unwrap()).unwrap()
    }

    #[test]
    fn completable_with_order() {
        let g = world("");
        let r = analyze(&g, &[]);
        assert!(r.completable);
        assert_eq!(r.required_abilities, vec!["hook", "dash"]);
        assert!(r.softlock_rooms.is_empty());
        assert_eq!(r.route.len(), 3);
    }

    #[test]
    fn oneway_pit_is_softlock() {
        let g = world(
            "[[edges]]\nfrom = \"b\"\nto = \"pit\"\noneway = true\n[[rooms]]\nname = \"pit\"\n",
        );
        let r = analyze(&g, &[]);
        assert_eq!(r.softlock_rooms, vec!["pit"]);
    }

    #[test]
    fn trick_is_sequence_break() {
        let g = world("");
        let r = analyze(&g, &["wallclip".to_string()]);
        assert!(r.completable);
        assert_eq!(r.required_abilities, vec!["hook"]);
        let g2 = world(
            "[[edges]]\nfrom = \"a\"\nto = \"c\"\nrequires = [\"hook\"]\ntrick = \"jumpskip\"\n",
        );
        let r2 = analyze(&g2, &["jumpskip".to_string()]);
        assert_eq!(r2.sequence_breaks, vec!["dash sphere 1 -> 0"]);
    }
}
