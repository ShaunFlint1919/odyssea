//! 4X / strategy tech tree validator.
//!
//! Checks: duplicate ids, unknown prerequisites, cycles, unreachable techs,
//! era gating (a tech may not require a tech from a later era), unlocks that
//! reference unknown units/buildings, content never unlocked, and the per-era
//! cost growth curve. Also computes the research critical path (the most
//! expensive prerequisite chain) and the full-tree research time.

use crate::common::{GsError, GsResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Deserialize)]
pub struct TechTree {
    pub eras: Vec<String>,
    /// Research points per turn.
    pub research_rate: f64,
    /// Allowed ratio between consecutive era mean costs.
    #[serde(default = "d_min_g")]
    pub min_era_growth: f64,
    #[serde(default = "d_max_g")]
    pub max_era_growth: f64,
    #[serde(default)]
    pub units: Vec<String>,
    #[serde(default)]
    pub buildings: Vec<String>,
    pub techs: Vec<Tech>,
}
fn d_min_g() -> f64 {
    1.1
}
fn d_max_g() -> f64 {
    3.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tech {
    pub id: String,
    pub era: String,
    pub cost: f64,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub unlocks: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EraStat {
    pub era: String,
    pub techs: usize,
    pub mean_cost: f64,
    pub growth: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TreeReport {
    pub techs: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub eras: Vec<EraStat>,
    pub critical_path: Vec<String>,
    pub critical_cost: f64,
    pub critical_turns: f64,
    pub total_cost: f64,
    pub total_turns: f64,
    pub max_depth: usize,
    pub pass: bool,
}

pub fn analyze(tree: &TechTree) -> GsResult<TreeReport> {
    if tree.research_rate <= 0.0 {
        return Err(GsError::Invalid("research_rate must be > 0".into()));
    }
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let n = tree.techs.len();
    let mut idx: HashMap<&str, usize> = HashMap::new();
    for (i, t) in tree.techs.iter().enumerate() {
        if idx.insert(t.id.as_str(), i).is_some() {
            errors.push(format!("duplicate tech id '{}'", t.id));
        }
    }
    let era_of: HashMap<&str, usize> = tree
        .eras
        .iter()
        .enumerate()
        .map(|(i, e)| (e.as_str(), i))
        .collect();
    let content: HashSet<&str> = tree
        .units
        .iter()
        .chain(&tree.buildings)
        .map(|s| s.as_str())
        .collect();
    let mut unlocked: HashSet<&str> = HashSet::new();
    let mut prereqs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, t) in tree.techs.iter().enumerate() {
        if t.cost <= 0.0 {
            errors.push(format!("tech '{}' has non-positive cost", t.id));
        }
        let my_era = era_of.get(t.era.as_str()).copied();
        if my_era.is_none() {
            errors.push(format!("tech '{}' uses unknown era '{}'", t.id, t.era));
        }
        for r in &t.requires {
            match idx.get(r.as_str()) {
                None => errors.push(format!("tech '{}' requires unknown tech '{r}'", t.id)),
                Some(&j) => {
                    prereqs[i].push(j);
                    let pe = era_of.get(tree.techs[j].era.as_str()).copied();
                    if let (Some(me), Some(pe)) = (my_era, pe) {
                        if pe > me {
                            errors.push(format!(
                                "era gating: '{}' ({}) requires later-era '{}' ({})",
                                t.id, t.era, r, tree.techs[j].era
                            ));
                        }
                    }
                }
            }
        }
        for u in &t.unlocks {
            if !content.contains(u.as_str()) {
                errors.push(format!(
                    "tech '{}' unlocks unknown unit/building '{u}'",
                    t.id
                ));
            }
            unlocked.insert(u.as_str());
        }
    }
    for c in tree.units.iter().chain(&tree.buildings) {
        if !unlocked.contains(c.as_str()) {
            warnings.push(format!("'{c}' is never unlocked by any tech"));
        }
    }

    // Kahn topological order; leftovers are on or behind a cycle.
    let mut indeg: Vec<usize> = prereqs.iter().map(|p| p.len()).collect();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, ps) in prereqs.iter().enumerate() {
        for &p in ps {
            dependents[p].push(i);
        }
    }
    let mut order: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut head = 0;
    while head < order.len() {
        let v = order[head];
        head += 1;
        for &d in &dependents[v] {
            indeg[d] -= 1;
            if indeg[d] == 0 {
                order.push(d);
            }
        }
    }
    let mut stuck: Vec<usize> = (0..n).filter(|&i| indeg[i] > 0).collect();
    if !stuck.is_empty() {
        stuck.sort_by_key(|&i| tree.techs[i].id.clone());
        let cyc = find_cycle(&prereqs, &stuck);
        if let Some(c) = cyc {
            let names: Vec<&str> = c.iter().map(|&i| tree.techs[i].id.as_str()).collect();
            errors.push(format!("cycle: {}", names.join(" -> ")));
        }
        let names: Vec<&str> = stuck.iter().map(|&i| tree.techs[i].id.as_str()).collect();
        errors.push(format!("unreachable techs: {}", names.join(", ")));
    }
    // Techs whose prerequisites are unknown are also unreachable.
    for t in &tree.techs {
        if t.requires.iter().any(|r| !idx.contains_key(r.as_str())) {
            errors.push(format!(
                "tech '{}' is unreachable (missing prerequisite)",
                t.id
            ));
        }
    }

    // Critical path over the acyclic part: finish[i] = cost[i] + max finish[prereq].
    let mut finish = vec![0.0f64; n];
    let mut depth = vec![0usize; n];
    let mut best_prev: Vec<Option<usize>> = vec![None; n];
    for &v in &order {
        let mut f = 0.0;
        for &p in &prereqs[v] {
            if finish[p] > f {
                f = finish[p];
                best_prev[v] = Some(p);
            }
            depth[v] = depth[v].max(depth[p] + 1);
        }
        finish[v] = f + tree.techs[v].cost.max(0.0);
    }
    let end = order
        .iter()
        .copied()
        .max_by(|&a, &b| finish[a].total_cmp(&finish[b]));
    let mut critical_path = Vec::new();
    let mut cur = end;
    while let Some(v) = cur {
        critical_path.push(tree.techs[v].id.clone());
        cur = best_prev[v];
    }
    critical_path.reverse();
    let critical_cost = end.map(|e| finish[e]).unwrap_or(0.0);

    let mut eras = Vec::new();
    let mut prev_mean: Option<f64> = None;
    for e in &tree.eras {
        let costs: Vec<f64> = tree
            .techs
            .iter()
            .filter(|t| &t.era == e)
            .map(|t| t.cost)
            .collect();
        if costs.is_empty() {
            warnings.push(format!("era '{e}' has no techs"));
            eras.push(EraStat {
                era: e.clone(),
                techs: 0,
                mean_cost: 0.0,
                growth: None,
            });
            continue;
        }
        let m = costs.iter().sum::<f64>() / costs.len() as f64;
        let growth = prev_mean.map(|p| m / p);
        if let Some(g) = growth {
            if g < tree.min_era_growth || g > tree.max_era_growth {
                errors.push(format!(
                    "era '{e}' cost growth x{g:.2} outside [{:.2}, {:.2}]",
                    tree.min_era_growth, tree.max_era_growth
                ));
            }
        }
        prev_mean = Some(m);
        eras.push(EraStat {
            era: e.clone(),
            techs: costs.len(),
            mean_cost: m,
            growth,
        });
    }
    let total_cost: f64 = tree.techs.iter().map(|t| t.cost.max(0.0)).sum();
    Ok(TreeReport {
        techs: n,
        pass: errors.is_empty(),
        errors,
        warnings,
        eras,
        critical_path,
        critical_cost,
        critical_turns: critical_cost / tree.research_rate,
        total_cost,
        total_turns: total_cost / tree.research_rate,
        max_depth: order.iter().map(|&v| depth[v]).max().unwrap_or(0),
    })
}

/// DFS within the stuck set to extract one concrete cycle.
fn find_cycle(prereqs: &[Vec<usize>], stuck: &[usize]) -> Option<Vec<usize>> {
    let in_stuck: HashSet<usize> = stuck.iter().copied().collect();
    let mut state = vec![0u8; prereqs.len()]; // 0 new, 1 on stack, 2 done
    let mut stack: Vec<usize> = Vec::new();
    fn dfs(
        v: usize,
        prereqs: &[Vec<usize>],
        in_stuck: &HashSet<usize>,
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<usize>> {
        state[v] = 1;
        stack.push(v);
        for &p in &prereqs[v] {
            if !in_stuck.contains(&p) {
                continue;
            }
            if state[p] == 1 {
                let pos = stack.iter().position(|&x| x == p).unwrap_or(0);
                let mut c = stack[pos..].to_vec();
                c.push(p);
                return Some(c);
            }
            if state[p] == 0 {
                if let Some(c) = dfs(p, prereqs, in_stuck, state, stack) {
                    return Some(c);
                }
            }
        }
        stack.pop();
        state[v] = 2;
        None
    }
    for &s in stuck {
        if state[s] == 0 {
            if let Some(c) = dfs(s, prereqs, &in_stuck, &mut state, &mut stack) {
                return Some(c);
            }
        }
    }
    None
}

pub fn render(r: &TreeReport) -> String {
    let mut s = format!("{} techs, max depth {}\neras:\n", r.techs, r.max_depth);
    for e in &r.eras {
        s += &format!(
            "  {:<14} {:>3} techs, mean cost {:>8.1}{}\n",
            e.era,
            e.techs,
            e.mean_cost,
            e.growth
                .map(|g| format!(", growth x{g:.2}"))
                .unwrap_or_default()
        );
    }
    s += &format!(
        "critical path ({:.0} RP, {:.1} turns): {}\nfull tree: {:.0} RP, {:.1} turns\n",
        r.critical_cost,
        r.critical_turns,
        r.critical_path.join(" -> "),
        r.total_cost,
        r.total_turns
    );
    for w in &r.warnings {
        s += &format!("warn: {w}\n");
    }
    for e in &r.errors {
        s += &format!("FAIL: {e}\n");
    }
    s += if r.pass {
        "RESULT: pass\n"
    } else {
        "RESULT: fail\n"
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tech(id: &str, era: &str, cost: f64, req: &[&str]) -> Tech {
        Tech {
            id: id.into(),
            era: era.into(),
            cost,
            requires: req.iter().map(|s| s.to_string()).collect(),
            unlocks: vec![],
        }
    }

    fn tree(techs: Vec<Tech>) -> TechTree {
        TechTree {
            eras: vec!["early".into(), "late".into()],
            research_rate: 10.0,
            min_era_growth: 1.1,
            max_era_growth: 4.0,
            units: vec![],
            buildings: vec![],
            techs,
        }
    }

    #[test]
    fn critical_path_follows_most_expensive_chain() {
        let r = analyze(&tree(vec![
            tech("a", "early", 10.0, &[]),
            tech("b", "early", 30.0, &[]),
            tech("c", "late", 50.0, &["a", "b"]),
        ]))
        .unwrap();
        assert!(r.pass, "{:?}", r.errors);
        assert_eq!(r.critical_path, vec!["b", "c"]);
        assert_eq!(r.critical_cost, 80.0);
        assert_eq!(r.critical_turns, 8.0);
    }

    #[test]
    fn detects_cycle_and_era_gating() {
        let r = analyze(&tree(vec![
            tech("a", "early", 10.0, &["c"]),
            tech("b", "early", 10.0, &["a"]),
            tech("c", "late", 30.0, &["b"]),
        ]))
        .unwrap();
        assert!(!r.pass);
        assert!(r.errors.iter().any(|e| e.starts_with("cycle")));
        assert!(r.errors.iter().any(|e| e.starts_with("era gating")));
    }

    #[test]
    fn unknown_unlock_is_an_error() {
        let mut t = tree(vec![
            tech("a", "early", 10.0, &[]),
            tech("b", "late", 20.0, &["a"]),
        ]);
        t.techs[0].unlocks.push("phantom".into());
        let r = analyze(&t).unwrap();
        assert!(r.errors.iter().any(|e| e.contains("phantom")));
    }
}
