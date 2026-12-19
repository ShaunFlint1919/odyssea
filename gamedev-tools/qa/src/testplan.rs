//! Pairwise (all-pairs) test-matrix generation with exclusion constraints.
//!
//! Spec TOML:
//! ```toml
//! [parameters]
//! platform = ["windows", "macos", "ps5"]
//! language = ["en", "ja"]
//! [[exclude]]
//! platform = "macos"
//! renderer = ["dx12", "vulkan"]
//! ```
//! An exclude rule forbids any case whose values match every key of the rule
//! (a list value matches any of its entries).

use crate::common::{QaError, Result, Rng};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct Spec {
    pub names: Vec<String>,
    pub values: Vec<Vec<String>>,
    /// Each rule: list of (param index, allowed value indices).
    pub excludes: Vec<Vec<(usize, BTreeSet<usize>)>>,
}

pub type Case = Vec<usize>;

pub fn parse_spec(text: &str) -> Result<Spec> {
    let v: toml::Value = toml::from_str(text).map_err(|e| QaError::Parse(format!("spec: {e}")))?;
    let params = v
        .get("parameters")
        .and_then(|p| p.as_table())
        .ok_or_else(|| QaError::Invalid("missing [parameters] table".into()))?;
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (k, vals) in params {
        let arr = vals
            .as_array()
            .ok_or_else(|| QaError::Invalid(format!("parameter '{k}' must be an array")))?;
        let vs: Vec<String> = arr.iter().map(value_str).collect();
        if vs.is_empty() {
            return Err(QaError::Invalid(format!("parameter '{k}' has no values")));
        }
        names.push(k.clone());
        values.push(vs);
    }
    if names.len() < 2 {
        return Err(QaError::Invalid("need at least 2 parameters".into()));
    }
    let mut excludes = Vec::new();
    if let Some(ex) = v.get("exclude").and_then(|e| e.as_array()) {
        for rule in ex {
            let t = rule
                .as_table()
                .ok_or_else(|| QaError::Invalid("exclude must be a table".into()))?;
            let mut r = Vec::new();
            for (k, val) in t {
                let pi = names.iter().position(|n| n == k).ok_or_else(|| {
                    QaError::Invalid(format!("exclude references unknown parameter '{k}'"))
                })?;
                let wanted: Vec<String> = match val.as_array() {
                    Some(a) => a.iter().map(value_str).collect(),
                    None => vec![value_str(val)],
                };
                let mut set = BTreeSet::new();
                for w in wanted {
                    let vi = values[pi].iter().position(|x| *x == w).ok_or_else(|| {
                        QaError::Invalid(format!("exclude: '{w}' is not a value of '{k}'"))
                    })?;
                    set.insert(vi);
                }
                r.push((pi, set));
            }
            excludes.push(r);
        }
    }
    Ok(Spec {
        names,
        values,
        excludes,
    })
}

fn value_str(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// True if a (possibly partial; `None` = unassigned) case violates a rule.
fn violates(spec: &Spec, case: &[Option<usize>]) -> bool {
    spec.excludes.iter().any(|rule| {
        rule.iter()
            .all(|(p, set)| case[*p].is_some_and(|v| set.contains(&v)))
    })
}

/// Can this partial assignment be completed into a valid full case?
fn completable(spec: &Spec, case: &mut Vec<Option<usize>>) -> bool {
    if violates(spec, case) {
        return false;
    }
    let Some(p) = case.iter().position(|c| c.is_none()) else {
        return true;
    };
    for v in 0..spec.values[p].len() {
        case[p] = Some(v);
        if completable(spec, case) {
            case[p] = None;
            return true;
        }
    }
    case[p] = None;
    false
}

type Pair = (usize, usize, usize, usize); // (p1, v1, p2, v2), p1 < p2

fn pairs_of(case: &[usize]) -> impl Iterator<Item = Pair> + '_ {
    (0..case.len()).flat_map(move |a| ((a + 1)..case.len()).map(move |b| (a, case[a], b, case[b])))
}

/// All value pairs that appear in at least one valid case.
pub fn feasible_pairs(spec: &Spec) -> BTreeSet<Pair> {
    let n = spec.names.len();
    let mut out = BTreeSet::new();
    for a in 0..n {
        for b in (a + 1)..n {
            for va in 0..spec.values[a].len() {
                for vb in 0..spec.values[b].len() {
                    let mut c = vec![None; n];
                    c[a] = Some(va);
                    c[b] = Some(vb);
                    if completable(spec, &mut c) {
                        out.insert((a, va, b, vb));
                    }
                }
            }
        }
    }
    out
}

/// Greedy AETG-style pairwise generation. Deterministic for a given seed.
pub fn generate(spec: &Spec, seed: u64, candidates: usize) -> Vec<Case> {
    let mut rng = Rng::new(seed);
    let mut uncovered = feasible_pairs(spec);
    let n = spec.names.len();
    // Dense membership table mirroring `uncovered` for O(1) lookups in the
    // gain loops; the ordered set still drives seed picking.
    let mut base = vec![0usize; n * n];
    let mut slots = 0usize;
    for a in 0..n {
        for b in (a + 1)..n {
            base[a * n + b] = slots;
            slots += spec.values[a].len() * spec.values[b].len();
        }
    }
    let slot = |&(a, va, b, vb): &Pair| base[a * n + b] + va * spec.values[b].len() + vb;
    let mut is_unc = vec![false; slots];
    for pr in &uncovered {
        is_unc[slot(pr)] = true;
    }
    let mut cases = Vec::new();
    while !uncovered.is_empty() {
        let seeds: Vec<Pair> = uncovered.iter().copied().collect();
        let mut best: Option<(usize, Case)> = None;
        for _ in 0..candidates.max(1) {
            let (a, va, b, vb) = *rng.pick(&seeds);
            let mut c: Vec<Option<usize>> = vec![None; n];
            c[a] = Some(va);
            c[b] = Some(vb);
            let mut order: Vec<usize> = (0..n).filter(|&p| p != a && p != b).collect();
            rng.shuffle(&mut order);
            for p in order {
                let mut best_v = None;
                let mut best_gain = -1i64;
                let mut vals: Vec<usize> = (0..spec.values[p].len()).collect();
                rng.shuffle(&mut vals);
                for v in vals {
                    c[p] = Some(v);
                    // `completable` restores `c` before returning
                    if !completable(spec, &mut c) {
                        continue;
                    }
                    let gain = (0..n)
                        .filter(|&q| q != p)
                        .filter_map(|q| {
                            c[q].map(|vq| if q < p { (q, vq, p, v) } else { (p, v, q, vq) })
                        })
                        .filter(|pr| is_unc[slot(pr)])
                        .count() as i64;
                    if gain > best_gain {
                        best_gain = gain;
                        best_v = Some(v);
                    }
                }
                c[p] = best_v;
            }
            if c.iter().any(|x| x.is_none()) {
                continue;
            }
            let full: Case = c.into_iter().flatten().collect();
            let gain = pairs_of(&full).filter(|p| is_unc[slot(p)]).count();
            if best.as_ref().is_none_or(|(g, _)| gain > *g) {
                best = Some((gain, full));
            }
        }
        let Some((gain, case)) = best else { break };
        if gain == 0 {
            break;
        }
        for p in pairs_of(&case) {
            if uncovered.remove(&p) {
                is_unc[slot(&p)] = false;
            }
        }
        cases.push(case);
    }
    cases
}

#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    pub cases: usize,
    pub full_matrix: u128,
    pub valid_full_matrix: Option<u64>,
    pub feasible_pairs: usize,
    pub covered_pairs: usize,
    pub coverage_pct: f64,
    pub invalid_cases: usize,
    pub missing: Vec<String>,
}

pub fn coverage(spec: &Spec, cases: &[Case]) -> Coverage {
    let feasible = feasible_pairs(spec);
    let mut covered = BTreeSet::new();
    let mut invalid = 0;
    for c in cases {
        let opt: Vec<Option<usize>> = c.iter().map(|&v| Some(v)).collect();
        if violates(spec, &opt) {
            invalid += 1;
            continue;
        }
        covered.extend(pairs_of(c).filter(|p| feasible.contains(p)));
    }
    let full: u128 = spec.values.iter().map(|v| v.len() as u128).product();
    let valid_full = (full <= 200_000).then(|| count_valid(spec));
    let missing = feasible
        .difference(&covered)
        .map(|&(a, va, b, vb)| {
            format!(
                "{}={} & {}={}",
                spec.names[a], spec.values[a][va], spec.names[b], spec.values[b][vb]
            )
        })
        .collect();
    Coverage {
        cases: cases.len(),
        full_matrix: full,
        valid_full_matrix: valid_full,
        feasible_pairs: feasible.len(),
        covered_pairs: covered.len(),
        coverage_pct: if feasible.is_empty() {
            100.0
        } else {
            covered.len() as f64 / feasible.len() as f64 * 100.0
        },
        invalid_cases: invalid,
        missing,
    }
}

fn count_valid(spec: &Spec) -> u64 {
    fn rec(spec: &Spec, c: &mut Vec<Option<usize>>, p: usize) -> u64 {
        if violates(spec, c) {
            return 0;
        }
        if p == c.len() {
            return 1;
        }
        let mut n = 0;
        for v in 0..spec.values[p].len() {
            c[p] = Some(v);
            n += rec(spec, c, p + 1);
        }
        c[p] = None;
        n
    }
    rec(spec, &mut vec![None; spec.names.len()], 0)
}

pub fn to_csv(spec: &Spec, cases: &[Case]) -> String {
    let mut s = spec.names.join(",");
    s.push('\n');
    for c in cases {
        let row: Vec<&str> = c
            .iter()
            .enumerate()
            .map(|(p, &v)| spec.values[p][v].as_str())
            .collect();
        s.push_str(&row.join(","));
        s.push('\n');
    }
    s
}

pub fn parse_csv(spec: &Spec, text: &str) -> Result<Vec<Case>> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header: Vec<&str> = lines
        .next()
        .ok_or_else(|| QaError::Parse("empty plan".into()))?
        .split(',')
        .map(str::trim)
        .collect();
    let idx: Vec<usize> = spec
        .names
        .iter()
        .map(|n| {
            header
                .iter()
                .position(|h| h == n)
                .ok_or_else(|| QaError::Parse(format!("plan lacks column '{n}'")))
        })
        .collect::<Result<_>>()?;
    lines
        .enumerate()
        .map(|(i, l)| {
            let cols: Vec<&str> = l.split(',').map(str::trim).collect();
            idx.iter()
                .enumerate()
                .map(|(p, &col)| {
                    let v = cols
                        .get(col)
                        .ok_or_else(|| QaError::Parse(format!("row {}: missing column", i + 2)))?;
                    spec.values[p].iter().position(|x| x == v).ok_or_else(|| {
                        QaError::Parse(format!(
                            "row {}: unknown value '{v}' for {}",
                            i + 2,
                            spec.names[p]
                        ))
                    })
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = r#"
[parameters]
platform = ["windows", "macos", "linux", "ps5"]
renderer = ["dx12", "vulkan", "metal"]
language = ["en", "ja", "de"]
quality = ["low", "high"]
[[exclude]]
platform = "macos"
renderer = ["dx12", "vulkan"]
[[exclude]]
platform = ["windows", "linux", "ps5"]
renderer = "metal"
"#;

    #[test]
    fn full_pairwise_coverage_with_constraints() {
        let spec = parse_spec(SPEC).unwrap();
        let cases = generate(&spec, 1, 20);
        let cov = coverage(&spec, &cases);
        assert_eq!(cov.coverage_pct, 100.0, "{:?}", cov.missing);
        assert_eq!(cov.invalid_cases, 0);
        assert!(cases.len() < 72 && cases.len() >= 9);
        assert_eq!(cov.full_matrix, 72);
        // 3 non-mac platforms x 2 renderers x 3 x 2 + macos x metal x 3 x 2
        assert_eq!(cov.valid_full_matrix, Some(42));
        // infeasible pairs (macos+dx12) are not required
        assert_eq!(cov.feasible_pairs, all_pairs_count(&spec) - 2 - 3);
    }

    fn all_pairs_count(spec: &Spec) -> usize {
        let n = spec.values.len();
        (0..n)
            .flat_map(|a| ((a + 1)..n).map(move |b| (a, b)))
            .map(|(a, b)| spec.values[a].len() * spec.values[b].len())
            .sum()
    }

    #[test]
    fn csv_roundtrip_and_incomplete_plan() {
        let spec = parse_spec(SPEC).unwrap();
        let cases = generate(&spec, 3, 10);
        let back = parse_csv(&spec, &to_csv(&spec, &cases)).unwrap();
        assert_eq!(back, cases);
        let cov = coverage(&spec, &cases[..2]);
        assert!(cov.coverage_pct < 100.0 && !cov.missing.is_empty());
    }

    #[test]
    fn bad_exclude_rejected() {
        let bad = "[parameters]\na=[\"x\"]\nb=[\"y\"]\n[[exclude]]\nc=\"z\"\n";
        assert!(parse_spec(bad).is_err());
    }
}
