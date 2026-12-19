//! Watch-free hot-reload planning: content hashes vs a stored manifest give
//! the changed set; the reverse dependency graph expands it to the minimal
//! reload set, emitted in dependency-first order.

use crate::common::{read_to_string, EngError, Result, Rng};
use crate::hash::xxh64;
use crate::jobs::Graph;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

#[derive(Debug, Deserialize)]
struct AssetSpec {
    path: String,
    #[serde(default)]
    deps: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AssetFile {
    #[serde(default)]
    asset: Vec<AssetSpec>,
}

/// Parses `[[asset]] path = ".." deps = [..]` into a DAG (preds = deps,
/// succs = dependents). Unknown deps are an error.
pub fn parse_asset_graph(text: &str) -> Result<Graph> {
    let f: AssetFile = toml::from_str(text).map_err(|e| EngError::Parse(e.to_string()))?;
    let mut idx = HashMap::new();
    for (i, a) in f.asset.iter().enumerate() {
        if idx.insert(a.path.as_str(), i as u32).is_some() {
            return Err(EngError::Invalid(format!("duplicate asset '{}'", a.path)));
        }
    }
    let mut deps = Vec::with_capacity(f.asset.len());
    for a in &f.asset {
        let mut d = Vec::with_capacity(a.deps.len());
        for p in &a.deps {
            d.push(*idx.get(p.as_str()).ok_or_else(|| {
                EngError::Invalid(format!("asset '{}' depends on unknown '{p}'", a.path))
            })?);
        }
        deps.push(d);
    }
    let names: Vec<String> = f.asset.iter().map(|a| a.path.clone()).collect();
    let n = names.len();
    Ok(Graph::from_edges(names, vec![0; n], &deps))
}

#[derive(Debug, Serialize, Deserialize, Default, Clone, PartialEq)]
pub struct Manifest {
    pub version: u32,
    pub hashes: BTreeMap<String, String>,
}

impl Manifest {
    pub fn load(path: &str) -> Result<Manifest> {
        serde_json::from_str(&read_to_string(path)?)
            .map_err(|e| EngError::Parse(format!("{path}: {e}")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    New,
    Modified,
    Deleted,
}

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:016x}", xxh64(bytes, 0))
}

/// Hashes each asset under `root`; returns (current manifest, changes vs `old`).
pub fn scan(g: &Graph, root: &str, old: &Manifest) -> (Manifest, Vec<(u32, Change)>) {
    let mut cur = Manifest {
        version: 1,
        hashes: BTreeMap::new(),
    };
    let mut changes = Vec::new();
    for (i, name) in g.names.iter().enumerate() {
        let path = std::path::Path::new(root).join(name);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let h = content_hash(&bytes);
                match old.hashes.get(name) {
                    None => changes.push((i as u32, Change::New)),
                    Some(o) if *o != h => changes.push((i as u32, Change::Modified)),
                    _ => {}
                }
                cur.hashes.insert(name.clone(), h);
            }
            Err(_) => changes.push((i as u32, Change::Deleted)),
        }
    }
    (cur, changes)
}

/// Reusable planner: every buffer is sized once (allocation-free steady state).
pub struct Planner {
    mark: Vec<u32>,
    stamp: u32,
    set: Vec<u32>,
    indeg: Vec<u32>,
    heap: BinaryHeap<Reverse<u32>>,
    pub order: Vec<u32>,
}

impl Planner {
    pub fn new(n: usize) -> Self {
        Planner {
            mark: vec![0; n],
            stamp: 0,
            set: Vec::with_capacity(n),
            indeg: vec![0; n],
            heap: BinaryHeap::with_capacity(n),
            order: Vec::with_capacity(n),
        }
    }

    /// Reload set = changed ∪ transitive dependents, ordered deps-first
    /// (lowest index among ready nodes first, so the plan is deterministic).
    /// Returns false if the reload set contains a cycle.
    pub fn plan(&mut self, g: &Graph, changed: &[u32]) -> bool {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.mark.iter_mut().for_each(|m| *m = 0);
            self.stamp = 1;
        }
        let st = self.stamp;
        self.set.clear();
        self.order.clear();
        for &c in changed {
            if self.mark[c as usize] != st {
                self.mark[c as usize] = st;
                self.set.push(c);
            }
        }
        let mut head = 0;
        while head < self.set.len() {
            let v = self.set[head] as usize;
            head += 1;
            for &s in g.succs_of(v) {
                if self.mark[s as usize] != st {
                    self.mark[s as usize] = st;
                    self.set.push(s);
                }
            }
        }
        for &v in &self.set {
            let d = g
                .preds_of(v as usize)
                .iter()
                .filter(|&&p| self.mark[p as usize] == st)
                .count();
            self.indeg[v as usize] = d as u32;
            if d == 0 {
                self.heap.push(Reverse(v));
            }
        }
        while let Some(Reverse(v)) = self.heap.pop() {
            self.order.push(v);
            for &s in g.succs_of(v as usize) {
                self.indeg[s as usize] -= 1;
                if self.indeg[s as usize] == 0 {
                    self.heap.push(Reverse(s));
                }
            }
        }
        self.order.len() == self.set.len()
    }

    pub fn reload_set_len(&self) -> usize {
        self.set.len()
    }
}

/// Synthetic content DAG shaped like a real project: 60% leaves (textures,
/// sounds, shader includes), 25% materials/shaders (1-3 leaf deps), 12%
/// prefabs/meshes (1-4 mid-tier deps), 3% levels (8-32 prefab deps).
/// Tiers are laid out in order, so every dependency points backwards.
pub fn synthetic_graph(n: usize, seed: u64) -> Graph {
    let mut r = Rng::new(seed);
    let bounds = [0.60, 0.85, 0.97, 1.0].map(|f| ((n as f64 * f).round() as usize).min(n));
    let tier_of = |i: usize| bounds.iter().position(|&b| i < b).unwrap_or(3);
    let deps: Vec<Vec<u32>> = (0..n)
        .map(|i| {
            let t = tier_of(i);
            if t == 0 {
                return Vec::new();
            }
            let (lo, hi) = (if t == 1 { 0 } else { bounds[t - 2] }, bounds[t - 1]);
            if hi <= lo {
                return Vec::new();
            }
            let k = match t {
                1 => 1 + r.below(3),
                2 => 1 + r.below(4),
                _ => 8 + r.below(25),
            };
            let mut d: Vec<u32> = Vec::with_capacity(k as usize);
            for _ in 0..k {
                let p = (lo + r.below((hi - lo) as u32) as usize) as u32;
                if !d.contains(&p) {
                    d.push(p);
                }
            }
            d
        })
        .collect();
    Graph::from_edges(
        (0..n).map(|i| format!("asset{i}")).collect(),
        vec![0; n],
        &deps,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = r#"
        [[asset]]
        path = "shaders/common.glsl"
        [[asset]]
        path = "shaders/lit.glsl"
        deps = ["shaders/common.glsl"]
        [[asset]]
        path = "textures/rock.png"
        [[asset]]
        path = "materials/rock.mat"
        deps = ["shaders/lit.glsl", "textures/rock.png"]
        [[asset]]
        path = "levels/cave.lvl"
        deps = ["materials/rock.mat"]
        [[asset]]
        path = "ui/font.ttf"
    "#;

    #[test]
    fn minimal_reload_set_in_dependency_order() {
        let g = parse_asset_graph(G).unwrap();
        let mut p = Planner::new(g.len());
        assert!(p.plan(&g, &[0]));
        let names: Vec<&str> = p
            .order
            .iter()
            .map(|&i| g.names[i as usize].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "shaders/common.glsl",
                "shaders/lit.glsl",
                "materials/rock.mat",
                "levels/cave.lvl"
            ]
        );
        assert!(p.plan(&g, &[2, 5]));
        assert_eq!(p.order, vec![2, 3, 4, 5]);
        assert!(p.plan(&g, &[]));
        assert!(p.order.is_empty());
    }

    #[test]
    fn rejects_unknown_dependency() {
        assert!(parse_asset_graph("[[asset]]\npath = \"a\"\ndeps = [\"b\"]\n").is_err());
    }

    #[test]
    fn planner_order_respects_every_edge_on_random_graph() {
        let g = synthetic_graph(3000, 5);
        let mut p = Planner::new(g.len());
        assert!(p.plan(&g, &[10, 500, 2999]));
        let mut pos = vec![usize::MAX; g.len()];
        for (k, &v) in p.order.iter().enumerate() {
            pos[v as usize] = k;
        }
        for &v in &p.order {
            for &s in g.succs_of(v as usize) {
                assert!(pos[s as usize] != usize::MAX, "dependent included");
                assert!(pos[s as usize] > pos[v as usize], "deps first");
            }
        }
    }
}
