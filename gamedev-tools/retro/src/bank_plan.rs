//! `retro-bank-plan`: assign assets to switchable memory banks.
//!
//! Assets have sizes, optional must-be-together groups, a `fixed` flag (lives
//! in the always-mapped bank) and dependencies. Groups are merged into units
//! (a group with any fixed member becomes fixed). Units are packed into
//! banks with first-fit-decreasing, then a seeded simulated-annealing pass
//! moves/swaps units to minimise references between *different switchable
//! banks* (those need a bank switch or trampoline), with the number of
//! banks used as a tie-breaker. References into the fixed bank are free.

use crate::common::{parse_toml, Result, RetroError, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    pub bank_size: usize,
    pub switchable_banks: usize,
    pub fixed_budget: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Asset {
    pub name: String,
    pub size: usize,
    #[serde(default)]
    pub fixed: bool,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Plan {
    pub config: Config,
    #[serde(rename = "asset", default)]
    pub assets: Vec<Asset>,
}

pub fn load(text: &str, what: &str) -> Result<Plan> {
    parse_toml(what, text)
}

#[derive(Debug, Clone, Serialize)]
pub struct BankReport {
    pub bank: String,
    pub used: usize,
    pub capacity: usize,
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CrossRef {
    pub from: String,
    pub to: String,
    pub from_bank: String,
    pub to_bank: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub banks: Vec<BankReport>,
    pub cross_bank_refs: Vec<CrossRef>,
    pub cross_bank_count: usize,
    pub greedy_cross: usize,
    pub fixed_to_switchable: usize,
    pub banks_used: usize,
    pub problems: Vec<String>,
    pub ok: bool,
}

struct Unit {
    members: Vec<usize>,
    size: usize,
    fixed: bool,
}

const FIXED: usize = usize::MAX;
const UNPLACED: usize = usize::MAX - 1;

fn bank_name(b: usize) -> String {
    if b == FIXED {
        "fixed".into()
    } else if b == UNPLACED {
        "unplaced".into()
    } else {
        format!("bank{}", b + 1)
    }
}

/// Cost: 1000 per switchable-to-other-switchable edge, +1 per bank used.
fn cost(edges: &[(usize, usize)], bank_of: &[usize], nbanks: usize) -> usize {
    let cross = edges
        .iter()
        .filter(|(a, b)| bank_of[*a] < nbanks && bank_of[*b] < nbanks && bank_of[*a] != bank_of[*b])
        .count();
    let mut used = vec![false; nbanks];
    for b in bank_of.iter().filter(|b| **b < nbanks) {
        used[*b] = true;
    }
    1000 * cross + used.iter().filter(|u| **u).count()
}

pub fn solve(p: &Plan, iterations: usize, seed: u64, max_cross: Option<usize>) -> Result<Report> {
    let c = &p.config;
    if c.bank_size == 0 {
        return Err(RetroError::invalid("bank_size must be > 0"));
    }
    let mut problems = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for (i, a) in p.assets.iter().enumerate() {
        if index.insert(a.name.as_str(), i).is_some() {
            problems.push(format!("duplicate asset '{}'", a.name));
        }
        if a.size == 0 {
            problems.push(format!("asset '{}' has size 0", a.name));
        }
    }
    // Units from groups.
    let mut unit_of = vec![0usize; p.assets.len()];
    let mut units: Vec<Unit> = Vec::new();
    let mut by_group: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, a) in p.assets.iter().enumerate() {
        let u = match a.group.as_deref() {
            Some(g) => *by_group.entry(g).or_insert_with(|| {
                units.push(Unit {
                    members: Vec::new(),
                    size: 0,
                    fixed: false,
                });
                units.len() - 1
            }),
            None => {
                units.push(Unit {
                    members: Vec::new(),
                    size: 0,
                    fixed: false,
                });
                units.len() - 1
            }
        };
        units[u].members.push(i);
        units[u].size += a.size;
        units[u].fixed |= a.fixed;
        unit_of[i] = u;
    }
    // Dependency edges between units.
    let mut edges = Vec::new();
    let mut asset_edges = Vec::new();
    for (i, a) in p.assets.iter().enumerate() {
        for d in &a.deps {
            match index.get(d.as_str()) {
                Some(&j) => {
                    asset_edges.push((i, j));
                    if unit_of[i] != unit_of[j] {
                        edges.push((unit_of[i], unit_of[j]));
                    }
                }
                None => problems.push(format!("'{}' depends on unknown asset '{d}'", a.name)),
            }
        }
    }
    // Fixed bank.
    let mut bank_of = vec![FIXED; units.len()];
    let fixed_used: usize = units.iter().filter(|u| u.fixed).map(|u| u.size).sum();
    if fixed_used > c.fixed_budget {
        problems.push(format!(
            "fixed bank needs {fixed_used} bytes, budget {}",
            c.fixed_budget
        ));
    }
    // First-fit decreasing for the rest.
    let mut free = vec![c.bank_size; c.switchable_banks];
    let mut order: Vec<usize> = (0..units.len()).filter(|u| !units[*u].fixed).collect();
    order.sort_by(|a, b| units[*b].size.cmp(&units[*a].size).then(a.cmp(b)));
    for u in order {
        match free.iter().position(|f| *f >= units[u].size) {
            Some(b) => {
                free[b] -= units[u].size;
                bank_of[u] = b;
            }
            None => {
                let names: Vec<&str> = units[u]
                    .members
                    .iter()
                    .map(|m| p.assets[*m].name.as_str())
                    .collect();
                problems.push(format!(
                    "cannot place {} ({} bytes): no bank has room",
                    names.join("+"),
                    units[u].size
                ));
                bank_of[u] = UNPLACED;
            }
        }
    }
    let greedy_cost = cost(&edges, &bank_of, c.switchable_banks);
    // Simulated annealing over moves and swaps.
    let movable: Vec<usize> = (0..units.len())
        .filter(|u| bank_of[*u] < c.switchable_banks)
        .collect();
    if problems.is_empty() && !movable.is_empty() && c.switchable_banks > 1 {
        let mut rng = Rng::new(seed);
        let mut cur = greedy_cost;
        let mut best = (cur, bank_of.clone());
        for it in 0..iterations {
            let temp = 300.0 * (1.0 - it as f32 / iterations as f32) + 0.01;
            let u = movable[rng.below(movable.len())];
            let from = bank_of[u];
            let to = rng.below(c.switchable_banks);
            if to == from {
                continue;
            }
            let swap = if free[to] >= units[u].size {
                None
            } else {
                let cands: Vec<usize> = movable
                    .iter()
                    .copied()
                    .filter(|v| {
                        bank_of[*v] == to
                            && free[from] + units[u].size >= units[*v].size
                            && free[to] + units[*v].size >= units[u].size
                    })
                    .collect();
                if cands.is_empty() {
                    continue;
                }
                Some(cands[rng.below(cands.len())])
            };
            let apply = |bank_of: &mut Vec<usize>, free: &mut Vec<usize>, fwd: bool| {
                let (a, b) = if fwd { (from, to) } else { (to, from) };
                // Add before subtracting so the unsigned counters never wrap.
                free[a] += units[u].size;
                if let Some(v) = swap {
                    free[b] += units[v].size;
                    free[a] -= units[v].size;
                    bank_of[v] = a;
                }
                free[b] -= units[u].size;
                bank_of[u] = b;
            };
            apply(&mut bank_of, &mut free, true);
            let new = cost(&edges, &bank_of, c.switchable_banks);
            let accept = new <= cur || rng.next_f32() < (-((new - cur) as f32) / temp).exp();
            if accept {
                cur = new;
                if cur < best.0 {
                    best = (cur, bank_of.clone());
                }
            } else {
                apply(&mut bank_of, &mut free, false);
            }
        }
        bank_of = best.1;
    }
    // Report.
    let asset_bank = |i: usize| bank_of[unit_of[i]];
    let mut banks = vec![BankReport {
        bank: "fixed".into(),
        used: 0,
        capacity: c.fixed_budget,
        assets: Vec::new(),
    }];
    for b in 0..c.switchable_banks {
        banks.push(BankReport {
            bank: bank_name(b),
            used: 0,
            capacity: c.bank_size,
            assets: Vec::new(),
        });
    }
    if bank_of.contains(&UNPLACED) {
        banks.push(BankReport {
            bank: "unplaced".into(),
            used: 0,
            capacity: 0,
            assets: Vec::new(),
        });
    }
    for (i, a) in p.assets.iter().enumerate() {
        let slot = match asset_bank(i) {
            FIXED => 0,
            UNPLACED => banks.len() - 1,
            b => b + 1,
        };
        banks[slot].used += a.size;
        banks[slot].assets.push(a.name.clone());
    }
    let mut cross = Vec::new();
    let mut f2s = 0;
    for &(i, j) in &asset_edges {
        let (bi, bj) = (asset_bank(i), asset_bank(j));
        let n = c.switchable_banks;
        if bi == FIXED && bj < n {
            f2s += 1;
        }
        if bi < n && bj < n && bi != bj {
            cross.push(CrossRef {
                from: p.assets[i].name.clone(),
                to: p.assets[j].name.clone(),
                from_bank: bank_name(bi),
                to_bank: bank_name(bj),
            });
        }
    }
    if let Some(m) = max_cross {
        if cross.len() > m {
            problems.push(format!(
                "{} cross-bank references exceed the limit of {m}",
                cross.len()
            ));
        }
    }
    let used = banks
        .iter()
        .skip(1)
        .filter(|b| b.used > 0 && b.bank != "unplaced")
        .count();
    Ok(Report {
        banks,
        cross_bank_count: cross.len(),
        cross_bank_refs: cross,
        greedy_cross: greedy_cost / 1000,
        fixed_to_switchable: f2s,
        banks_used: used,
        ok: problems.is_empty(),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(extra: &str) -> Plan {
        let t = format!(
            "[config]\nbank_size = 100\nswitchable_banks = 3\nfixed_budget = 50\n\
[[asset]]\nname = \"core\"\nsize = 40\nfixed = true\n\
[[asset]]\nname = \"a\"\nsize = 50\ndeps = [\"b\", \"core\"]\n\
[[asset]]\nname = \"b\"\nsize = 30\n\
[[asset]]\nname = \"c\"\nsize = 60\n\
[[asset]]\nname = \"d\"\nsize = 20\ngroup = \"g\"\n\
[[asset]]\nname = \"e\"\nsize = 20\ngroup = \"g\"\n{extra}"
        );
        load(&t, "t").unwrap()
    }

    #[test]
    fn annealing_colocates_dependencies() {
        let r = solve(&plan(""), 5000, 3, Some(0)).unwrap();
        assert!(r.ok, "{:?}", r.problems);
        let bank_with = |n: &str| {
            r.banks
                .iter()
                .find(|b| b.assets.iter().any(|a| a == n))
                .unwrap()
                .bank
                .clone()
        };
        assert_eq!(bank_with("a"), bank_with("b"));
        assert_eq!(bank_with("d"), bank_with("e"));
        assert_eq!(bank_with("core"), "fixed");
    }

    #[test]
    fn oversized_and_missing_are_problems() {
        let r = solve(
            &plan("[[asset]]\nname = \"huge\"\nsize = 101\ndeps = [\"nope\"]\n"),
            100,
            1,
            None,
        )
        .unwrap();
        assert!(!r.ok);
        assert!(r.problems.iter().any(|p| p.contains("cannot place huge")));
        assert!(r
            .problems
            .iter()
            .any(|p| p.contains("unknown asset 'nope'")));
    }
}
