//! Level progression checker. Rooms are connected by (optionally one-way) edges gated by
//! items (keys/abilities). Explores the full (room, inventory) state space to find
//! unreachable rooms, unobtainable items, self-locked keys, point-of-no-return softlocks
//! and the minimal item pickup order to reach the goal.

use crate::common::{FxHashMap, WorldError};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Deserialize)]
pub struct Level {
    pub start: String,
    pub goal: String,
    pub rooms: Vec<String>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub oneway: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub name: String,
    pub room: String,
    #[serde(default)]
    pub requires: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Report {
    pub ok: bool,
    pub errors: Vec<String>,
    pub states_explored: usize,
    pub unreachable_rooms: Vec<String>,
    pub unobtainable_items: Vec<String>,
    pub self_locked_items: Vec<String>,
    pub goal_reachable: bool,
    /// Minimal sequence of item pickups that reaches the goal.
    pub minimal_item_order: Option<Vec<String>>,
    /// Reachable states from which the goal can never be reached.
    pub softlocks: Vec<Softlock>,
    pub softlock_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Softlock {
    pub room: String,
    pub inventory: Vec<String>,
}

struct Compiled {
    rooms: Vec<String>,
    items: Vec<String>,
    start: usize,
    goal: usize,
    /// adj[room] = (to, requirement mask)
    adj: Vec<Vec<(usize, u64)>>,
    /// items_in[room] = (item index, requirement mask)
    items_in: Vec<Vec<(usize, u64)>>,
}

fn compile(l: &Level) -> Result<Compiled, Vec<String>> {
    let mut errors = Vec::new();
    let room_idx: BTreeMap<&str, usize> = l
        .rooms
        .iter()
        .enumerate()
        .map(|(i, r)| (r.as_str(), i))
        .collect();
    if room_idx.len() != l.rooms.len() {
        errors.push("duplicate room names".to_string());
    }
    let item_idx: BTreeMap<&str, usize> = l
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| (it.name.as_str(), i))
        .collect();
    if item_idx.len() != l.items.len() {
        errors.push("duplicate item names".to_string());
    }
    if l.items.len() > 63 {
        errors.push("at most 63 items are supported".to_string());
    }
    let mut room = |name: &str, ctx: &str| -> usize {
        room_idx.get(name).copied().unwrap_or_else(|| {
            errors.push(format!("{ctx} references unknown room '{name}'"));
            0
        })
    };
    let start = room(&l.start, "start");
    let goal = room(&l.goal, "goal");
    let mut edge_ends = Vec::new();
    for e in &l.edges {
        edge_ends.push((room(&e.from, "edge"), room(&e.to, "edge")));
    }
    let mut item_rooms = Vec::new();
    for it in &l.items {
        item_rooms.push(room(&it.room, &format!("item '{}'", it.name)));
    }
    let mut mask = |reqs: &[String], ctx: &str| -> u64 {
        let mut m = 0u64;
        for r in reqs {
            match item_idx.get(r.as_str()) {
                Some(&i) if i < 63 => m |= 1 << i,
                _ => errors.push(format!("{ctx} requires unknown item '{r}'")),
            }
        }
        m
    };
    let n = l.rooms.len();
    let mut adj = vec![Vec::new(); n];
    for (e, &(a, b)) in l.edges.iter().zip(&edge_ends) {
        let m = mask(&e.requires, &format!("edge {}->{}", e.from, e.to));
        if a < n && b < n {
            adj[a].push((b, m));
            if !e.oneway {
                adj[b].push((a, m));
            }
        }
    }
    let mut items_in = vec![Vec::new(); n];
    for (i, (it, &r)) in l.items.iter().zip(&item_rooms).enumerate() {
        let m = mask(&it.requires, &format!("item '{}'", it.name));
        if r < n {
            items_in[r].push((i, m));
        }
    }
    if n == 0 {
        errors.push("level has no rooms".to_string());
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Compiled {
        rooms: l.rooms.clone(),
        items: l.items.iter().map(|i| i.name.clone()).collect(),
        start,
        goal,
        adj,
        items_in,
    })
}

/// Fixed-point closure: rooms reachable and items obtainable starting with `inv`
/// and ignoring one-way commitment (an optimistic bound).
fn closure(c: &Compiled, mut inv: u64) -> (Vec<bool>, u64) {
    loop {
        let mut seen = vec![false; c.rooms.len()];
        let mut q = VecDeque::from([c.start]);
        seen[c.start] = true;
        while let Some(r) = q.pop_front() {
            for &(to, m) in &c.adj[r] {
                if !seen[to] && m & inv == m {
                    seen[to] = true;
                    q.push_back(to);
                }
            }
        }
        let mut next = inv;
        for (r, list) in c.items_in.iter().enumerate() {
            if seen[r] {
                for &(i, m) in list {
                    if m & inv == m {
                        next |= 1 << i;
                    }
                }
            }
        }
        if next == inv {
            return (seen, inv);
        }
        inv = next;
    }
}

pub fn check(l: &Level, max_states: usize) -> Result<Report, WorldError> {
    let c = match compile(l) {
        Ok(c) => c,
        Err(errors) => {
            return Ok(Report {
                ok: false,
                errors,
                ..Default::default()
            })
        }
    };
    let mut rep = Report::default();
    let (rooms_ok, items_ok) = closure(&c, 0);
    for (i, r) in c.rooms.iter().enumerate() {
        if !rooms_ok[i] {
            rep.unreachable_rooms.push(r.clone());
        }
    }
    let all = if c.items.is_empty() {
        0
    } else {
        (1u64 << c.items.len()) - 1
    };
    for (i, name) in c.items.iter().enumerate() {
        if items_ok & (1 << i) == 0 {
            rep.unobtainable_items.push(name.clone());
            // Self-lock: unobtainable even when given every other item, but obtainable with itself.
            let without = closure(&c, all & !(1 << i)).1;
            if without & (1 << i) == 0 && closure(&c, all).1 & (1 << i) != 0 {
                rep.self_locked_items.push(name.clone());
            }
        }
    }
    // Exact state-space search over (room, inventory). Moving costs 0, pickups cost 1.
    let mut ids: FxHashMap<(usize, u64), usize> = FxHashMap::default();
    let mut states: Vec<(usize, u64)> = Vec::new();
    let mut parent: Vec<(usize, Option<usize>)> = Vec::new(); // (parent state, item picked)
    let mut dist: Vec<usize> = Vec::new();
    // Reverse transitions as a flat (target, source) list; turned into CSR below.
    let mut rev_edges: Vec<(usize, usize)> = Vec::new();
    let mut dq = VecDeque::new();
    ids.insert((c.start, 0), 0);
    states.push((c.start, 0));
    parent.push((usize::MAX, None));
    dist.push(0);
    dq.push_back(0usize);
    let mut succ: Vec<(usize, u64, Option<usize>)> = Vec::new();
    while let Some(s) = dq.pop_front() {
        let (room, inv) = states[s];
        succ.clear();
        for &(to, m) in &c.adj[room] {
            if m & inv == m {
                succ.push((to, inv, None));
            }
        }
        for &(i, m) in &c.items_in[room] {
            if inv & (1 << i) == 0 && m & inv == m {
                succ.push((room, inv | (1 << i), Some(i)));
            }
        }
        for &(to, ninv, picked) in &succ {
            let cost = dist[s] + usize::from(picked.is_some());
            let id = match ids.entry((to, ninv)) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    if states.len() >= max_states {
                        return Err(WorldError::Invalid(format!(
                            "state space exceeds {max_states} states"
                        )));
                    }
                    let id = states.len();
                    e.insert(id);
                    states.push((to, ninv));
                    parent.push((s, picked));
                    dist.push(usize::MAX);
                    id
                }
            };
            rev_edges.push((id, s));
            if cost < dist[id] {
                dist[id] = cost;
                parent[id] = (s, picked);
                if picked.is_some() {
                    dq.push_back(id);
                } else {
                    dq.push_front(id);
                }
            }
        }
    }
    rep.states_explored = states.len();
    // CSR of predecessors (the backward search below only needs the set of them).
    let mut rev_start = vec![0usize; states.len() + 1];
    for &(t, _) in &rev_edges {
        rev_start[t + 1] += 1;
    }
    for k in 0..states.len() {
        rev_start[k + 1] += rev_start[k];
    }
    let mut fill = rev_start.clone();
    let mut rev_src = vec![0usize; rev_edges.len()];
    for &(t, s) in &rev_edges {
        rev_src[fill[t]] = s;
        fill[t] += 1;
    }
    drop(rev_edges);
    // Backward reachability from goal states.
    let mut can_win = vec![false; states.len()];
    let mut stack: Vec<usize> = (0..states.len())
        .filter(|&s| states[s].0 == c.goal)
        .collect();
    for &s in &stack {
        can_win[s] = true;
    }
    while let Some(s) = stack.pop() {
        for &p in &rev_src[rev_start[s]..rev_start[s + 1]] {
            if !can_win[p] {
                can_win[p] = true;
                stack.push(p);
            }
        }
    }
    rep.goal_reachable = can_win[0];
    // Minimal pickup order to any goal state.
    if let Some(best) = (0..states.len())
        .filter(|&s| states[s].0 == c.goal)
        .min_by_key(|&s| (dist[s], s))
    {
        let mut order = Vec::new();
        let mut cur = best;
        while cur != 0 {
            let (p, picked) = parent[cur];
            if let Some(i) = picked {
                order.push(c.items[i].clone());
            }
            cur = p;
        }
        order.reverse();
        rep.minimal_item_order = Some(order);
    }
    // Softlocks: states with no path to the goal. Report the smallest inventories per room.
    if rep.goal_reachable {
        let mut locks: Vec<(usize, u64)> = states
            .iter()
            .zip(&can_win)
            .filter(|(_, &w)| !w)
            .map(|(s, _)| *s)
            .collect();
        rep.softlock_count = locks.len();
        // Keys are unique per state, so an unstable sort gives the same order.
        locks.sort_unstable_by_key(|&(r, inv)| (inv.count_ones(), r, inv));
        let mut shown_rooms = Vec::new();
        for (r, inv) in locks {
            if shown_rooms.contains(&r) || shown_rooms.len() >= 10 {
                continue;
            }
            shown_rooms.push(r);
            rep.softlocks.push(Softlock {
                room: c.rooms[r].clone(),
                inventory: (0..c.items.len())
                    .filter(|i| inv & (1 << i) != 0)
                    .map(|i| c.items[i].clone())
                    .collect(),
            });
        }
    }
    if !rep.goal_reachable {
        rep.errors
            .push(format!("goal '{}' is not reachable", c.rooms[c.goal]));
    }
    if !rep.unreachable_rooms.is_empty() {
        rep.errors.push(format!(
            "unreachable rooms: {}",
            rep.unreachable_rooms.join(", ")
        ));
    }
    if !rep.unobtainable_items.is_empty() {
        rep.errors.push(format!(
            "unobtainable items: {}",
            rep.unobtainable_items.join(", ")
        ));
    }
    for i in &rep.self_locked_items {
        rep.errors
            .push(format!("item '{i}' is locked behind itself"));
    }
    if rep.softlock_count > 0 {
        rep.errors.push(format!(
            "{} softlocked states (goal unreachable after a point of no return)",
            rep.softlock_count
        ));
    }
    rep.ok = rep.errors.is_empty();
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(json: &str) -> Level {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn linear_key_order() {
        let l = level(
            r#"{"start":"a","goal":"d","rooms":["a","b","c","d"],
            "edges":[{"from":"a","to":"b"},{"from":"b","to":"c","requires":["red"]},
                     {"from":"c","to":"d","requires":["blue"]}],
            "items":[{"name":"red","room":"a"},{"name":"blue","room":"b"},{"name":"junk","room":"a"}]}"#,
        );
        let r = check(&l, 100_000).unwrap();
        assert!(r.ok, "{:?}", r.errors);
        let order = r.minimal_item_order.unwrap();
        assert_eq!(order.len(), 2);
        assert!(order.contains(&"red".to_string()) && order.contains(&"blue".to_string()));
    }

    #[test]
    fn self_locked_key() {
        let l = level(
            r#"{"start":"a","goal":"c","rooms":["a","b","c"],
            "edges":[{"from":"a","to":"b","requires":["key"]},{"from":"a","to":"c","requires":["key"]}],
            "items":[{"name":"key","room":"b"}]}"#,
        );
        let r = check(&l, 1000).unwrap();
        assert!(!r.ok);
        assert_eq!(r.self_locked_items, vec!["key".to_string()]);
        assert!(!r.goal_reachable);
    }

    #[test]
    fn oneway_softlock() {
        // Dropping into the pit without the rope is a point of no return.
        let l = level(
            r#"{"start":"a","goal":"g","rooms":["a","pit","g"],
            "edges":[{"from":"a","to":"pit","oneway":true},{"from":"pit","to":"g","requires":["rope"]}],
            "items":[{"name":"rope","room":"a"}]}"#,
        );
        let r = check(&l, 1000).unwrap();
        assert!(r.goal_reachable);
        assert!(r.softlock_count > 0);
        assert_eq!(r.softlocks[0].room, "pit");
        assert!(!r.ok);
    }

    #[test]
    fn unknown_names_reported() {
        let l = level(r#"{"start":"x","goal":"a","rooms":["a"],"edges":[],"items":[]}"#);
        let r = check(&l, 10).unwrap();
        assert!(!r.ok && r.errors[0].contains("unknown room"));
    }
}
