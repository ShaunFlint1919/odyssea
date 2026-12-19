//! Quest dependency validator: prerequisites, cycles, unreachable quests,
//! reward references, level gating against an XP curve, and critical path.

use crate::common::{sccs, Diag, Locator};
use crate::curves::CurveSpec;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Deserialize)]
pub struct XpCurve {
    #[serde(default = "default_max")]
    pub max_level: u32,
    #[serde(flatten)]
    pub spec: CurveSpec,
}

fn default_max() -> u32 {
    50
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Quest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "one")]
    pub level: u32,
    #[serde(default)]
    pub xp: u64,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub rewards: Vec<String>,
    /// Part of the main storyline.
    #[serde(default)]
    pub main: bool,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuestDb {
    pub curve: Option<XpCurve>,
    #[serde(default, rename = "quest")]
    pub quests: Vec<Quest>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuestReport {
    pub quests: usize,
    pub completable: usize,
    /// Longest prerequisite chain through the whole graph.
    pub critical_path: Vec<String>,
    pub critical_path_xp: u64,
    /// Longest chain that ends on a `main` quest.
    pub main_path: Vec<String>,
    /// Max level reachable from all completable quests (if a curve is given).
    pub max_reachable_level: Option<u32>,
}

/// Validate a quest database. `items` (if given) is the set of known item ids for rewards.
pub fn check(
    db: &QuestDb,
    items: Option<&HashSet<String>>,
    file: &str,
    text: &str,
) -> (QuestReport, Vec<Diag>) {
    let mut d = Vec::new();
    let qs = &db.quests;
    let n = qs.len();
    let loc = Locator::new(text);
    let at = |id: &str| loc.find("id", id);
    let mut idx: HashMap<&str, usize> = HashMap::new();
    for (i, q) in qs.iter().enumerate() {
        if idx.insert(q.id.as_str(), i).is_some() {
            d.push(
                Diag::error("Q001", format!("duplicate quest id '{}'", q.id)).at(file, at(&q.id)),
            );
        }
    }
    let mut adj = vec![Vec::new(); n];
    let mut broken = vec![false; n];
    for (i, q) in qs.iter().enumerate() {
        for r in &q.requires {
            match idx.get(r.as_str()) {
                Some(&j) => adj[i].push(j),
                None => {
                    broken[i] = true;
                    d.push(
                        Diag::error(
                            "Q002",
                            format!("quest '{}' requires unknown quest '{r}'", q.id),
                        )
                        .at(file, at(&q.id)),
                    );
                }
            }
        }
        if let Some(items) = items {
            for it in &q.rewards {
                if !items.contains(it) {
                    d.push(
                        Diag::error(
                            "Q003",
                            format!("quest '{}' rewards unknown item '{it}'", q.id),
                        )
                        .at(file, at(&q.id)),
                    );
                }
            }
        }
        if q.xp == 0 {
            d.push(
                Diag::warning("Q004", format!("quest '{}' grants no XP", q.id)).at(file, at(&q.id)),
            );
        }
    }
    for comp in sccs(n, &adj) {
        if comp.len() > 1 || adj[comp[0]].contains(&comp[0]) {
            let mut names: Vec<&str> = comp.iter().map(|&i| qs[i].id.as_str()).collect();
            names.sort();
            d.push(
                Diag::error(
                    "Q005",
                    format!("prerequisite cycle: {}", names.join(" -> ")),
                )
                .at(file, at(names[0])),
            );
            for &i in &comp {
                broken[i] = true;
            }
        }
    }
    // Completable = every prerequisite (transitively) is completable. Fixpoint over the graph.
    let mut done = vec![false; n];
    let mut order = Vec::new();
    loop {
        let mut changed = false;
        for i in 0..n {
            if !done[i] && !broken[i] && adj[i].iter().all(|&j| done[j]) {
                done[i] = true;
                order.push(i);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for i in 0..n {
        if !done[i] && !broken[i] {
            // Broken quests (unknown prereq / cycle) were already reported above.
            d.push(
                Diag::error(
                    "Q006",
                    format!(
                        "quest '{}' is unreachable (depends on a broken quest)",
                        qs[i].id
                    ),
                )
                .at(file, at(&qs[i].id)),
            );
        }
    }

    // Longest chain (by number of quests, tie-break by XP) in topological order.
    let mut best: Vec<(usize, u64, Option<usize>)> = vec![(0, 0, None); n];
    for &i in &order {
        let mut b = (1, qs[i].xp, None);
        for &j in &adj[i] {
            let (len, xp, _) = best[j];
            if (len + 1, xp + qs[i].xp) > (b.0, b.1) {
                b = (len + 1, xp + qs[i].xp, Some(j));
            }
        }
        best[i] = b;
    }
    let chain = |end: Option<usize>| {
        let mut v = Vec::new();
        let mut cur = end;
        while let Some(i) = cur {
            v.push(qs[i].id.clone());
            cur = best[i].2;
        }
        v.reverse();
        v
    };
    let end = order
        .iter()
        .copied()
        .max_by_key(|&i| (best[i].0, best[i].1));
    let main_end = order
        .iter()
        .copied()
        .filter(|&i| qs[i].main)
        .max_by_key(|&i| (best[i].0, best[i].1));

    // Level gating: XP available before quest q = XP of every completable quest that does not
    // (transitively) depend on q. If even that cannot reach q.level, q is gated out.
    let mut max_level = None;
    if let Some(curve) = &db.curve {
        if let Err(e) = curve.spec.validate() {
            d.push(Diag::error("Q007", format!("invalid [curve]: {e}")).at(file, None));
        } else {
            let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
            for (i, a) in adj.iter().enumerate() {
                for &j in a {
                    dependents[j].push(i);
                }
            }
            let total: u64 = order.iter().map(|&i| qs[i].xp).sum();
            max_level = Some(curve.spec.level_for(total as f64, curve.max_level));
            for &q in &order {
                let mut down: BTreeSet<usize> = BTreeSet::from([q]);
                let mut stack = vec![q];
                while let Some(v) = stack.pop() {
                    for &w in &dependents[v] {
                        if down.insert(w) {
                            stack.push(w);
                        }
                    }
                }
                let avail: u64 = order
                    .iter()
                    .filter(|i| !down.contains(i))
                    .map(|&i| qs[i].xp)
                    .sum();
                let lvl = curve.spec.level_for(avail as f64, curve.max_level);
                if qs[q].level > lvl {
                    d.push(
                        Diag::error(
                            "Q008",
                            format!(
                                "quest '{}' needs level {} but at most level {lvl} is reachable before it ({avail} XP available)",
                                qs[q].id, qs[q].level
                            ),
                        )
                        .at(file, at(&qs[q].id)),
                    );
                }
                for &j in &adj[q] {
                    if qs[j].level > qs[q].level {
                        d.push(
                            Diag::warning(
                                "Q009",
                                format!(
                                    "quest '{}' (level {}) requires higher-level '{}' (level {})",
                                    qs[q].id, qs[q].level, qs[j].id, qs[j].level
                                ),
                            )
                            .at(file, at(&qs[q].id)),
                        );
                    }
                }
            }
        }
    }
    let report = QuestReport {
        quests: n,
        completable: order.len(),
        critical_path_xp: end.map_or(0, |e| best[e].1),
        critical_path: chain(end),
        main_path: chain(main_end),
        max_reachable_level: max_level,
    };
    (report, d)
}

/// Quest ids with their prerequisite lists — used by `story-save`.
pub fn prereq_map(db: &QuestDb) -> BTreeMap<String, Vec<String>> {
    db.quests
        .iter()
        .map(|q| (q.id.clone(), q.requires.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(id: &str, level: u32, xp: u64, req: &[&str]) -> Quest {
        Quest {
            id: id.into(),
            name: String::new(),
            level,
            xp,
            requires: req.iter().map(|s| s.to_string()).collect(),
            rewards: vec![],
            main: false,
        }
    }

    #[test]
    fn critical_path_and_ok() {
        let db = QuestDb {
            curve: None,
            quests: vec![
                q("a", 1, 10, &[]),
                q("b", 1, 10, &["a"]),
                q("c", 1, 10, &["b"]),
                q("d", 1, 50, &["a"]),
            ],
        };
        let (r, d) = check(&db, None, "q.toml", "");
        assert!(d.iter().all(|x| !x.is_error()), "{d:?}");
        assert_eq!(r.critical_path, vec!["a", "b", "c"]);
        assert_eq!(r.completable, 4);
    }

    #[test]
    fn cycles_unknown_and_gating() {
        let db = QuestDb {
            curve: Some(XpCurve {
                max_level: 10,
                spec: CurveSpec::Polynomial {
                    coeffs: vec![0.0, 100.0],
                },
            }),
            quests: vec![
                q("a", 1, 100, &[]),
                q("x", 1, 10, &["y"]),
                q("y", 1, 10, &["x"]),
                q("z", 1, 10, &["ghost"]),
                q("w", 1, 10, &["z"]),
                q("high", 5, 10, &["a"]),
            ],
        };
        let (r, d) = check(&db, None, "q.toml", "");
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert!(codes.contains(&"Q005"));
        assert!(codes.contains(&"Q002"));
        assert!(codes.contains(&"Q006"));
        assert!(codes.contains(&"Q008"));
        assert_eq!(r.completable, 2);
    }
}
