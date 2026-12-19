//! City-builder / factory production-chain solver with exact rational math.
//!
//! Recipes consume inputs and produce outputs per cycle (`time_s`). Given
//! target output rates (per minute), the solver walks the item graph in
//! topological order (consumers first), computes the exact number of
//! buildings per recipe as a fraction, credits byproducts, totals raw
//! resources, power and workforce, and flags bottlenecks against optional raw
//! supply and budget limits. Cycles in the chosen recipe graph are reported.

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Exact rational number with i128 parts, always normalised (den > 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Q {
    pub n: i128,
    pub d: i128,
}

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

impl Q {
    pub fn new(n: i128, d: i128) -> Q {
        assert!(d != 0, "zero denominator");
        let s = if d < 0 { -1 } else { 1 };
        let g = gcd(n, d);
        Q {
            n: s * n / g,
            d: s * d / g,
        }
    }
    pub fn int(n: i128) -> Q {
        Q { n, d: 1 }
    }
    pub const ZERO: Q = Q { n: 0, d: 1 };
    pub fn ceil(self) -> i128 {
        self.n.div_euclid(self.d) + i128::from(self.n.rem_euclid(self.d) != 0)
    }
    pub fn to_f64(self) -> f64 {
        self.n as f64 / self.d as f64
    }
    pub fn is_pos(self) -> bool {
        self.n > 0
    }
    /// Parse "12", "2.5" or "10/3".
    pub fn parse(s: &str) -> Result<Q> {
        let bad = || GaError::Invalid(format!("bad rational '{s}'"));
        let s = s.trim();
        if let Some((a, b)) = s.split_once('/') {
            let (a, b): (i128, i128) = (
                a.trim().parse().map_err(|_| bad())?,
                b.trim().parse().map_err(|_| bad())?,
            );
            if b == 0 {
                return Err(bad());
            }
            return Ok(Q::new(a, b));
        }
        if let Some((i, f)) = s.split_once('.') {
            if f.len() > 12 {
                return Err(bad());
            }
            let d = 10i128.pow(f.len() as u32);
            let neg = i.starts_with('-');
            let ip: i128 = if i.is_empty() || i == "-" {
                0
            } else {
                i.parse().map_err(|_| bad())?
            };
            let fp: i128 = f.parse().map_err(|_| bad())?;
            return Ok(Q::new(ip * d + if neg { -fp } else { fp }, d));
        }
        Ok(Q::int(s.parse().map_err(|_| bad())?))
    }
}

impl std::ops::Add for Q {
    type Output = Q;
    fn add(self, o: Q) -> Q {
        Q::new(self.n * o.d + o.n * self.d, self.d * o.d)
    }
}
impl std::ops::Sub for Q {
    type Output = Q;
    fn sub(self, o: Q) -> Q {
        Q::new(self.n * o.d - o.n * self.d, self.d * o.d)
    }
}
impl std::ops::Mul for Q {
    type Output = Q;
    fn mul(self, o: Q) -> Q {
        Q::new(self.n * o.n, self.d * o.d)
    }
}
impl std::ops::Div for Q {
    type Output = Q;
    fn div(self, o: Q) -> Q {
        Q::new(self.n * o.d, self.d * o.n)
    }
}
impl PartialOrd for Q {
    fn partial_cmp(&self, o: &Q) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Q {
    fn cmp(&self, o: &Q) -> std::cmp::Ordering {
        (self.n * o.d).cmp(&(o.n * self.d))
    }
}
impl fmt::Display for Q {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.d == 1 {
            write!(f, "{}", self.n)
        } else {
            write!(f, "{}/{}", self.n, self.d)
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recipe {
    pub name: String,
    pub building: String,
    pub time_s: u32,
    #[serde(default)]
    pub inputs: BTreeMap<String, u32>,
    pub outputs: BTreeMap<String, u32>,
    #[serde(default)]
    pub power_kw: u32,
    #[serde(default)]
    pub workers: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Factory {
    pub recipes: Vec<Recipe>,
    /// Target output per minute, e.g. { lantern = "6" }.
    pub targets: BTreeMap<String, String>,
    /// Available raw supply per minute.
    #[serde(default)]
    pub raw_supply: BTreeMap<String, String>,
    #[serde(default)]
    pub max_power_kw: Option<u32>,
    #[serde(default)]
    pub max_workers: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub recipe: String,
    pub building: String,
    pub exact_buildings: String,
    pub buildings: i128,
    pub utilization: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProdReport {
    pub lines: Vec<Line>,
    pub raw_per_min: BTreeMap<String, String>,
    pub surplus_per_min: BTreeMap<String, String>,
    pub power_kw: f64,
    pub workers: i128,
    pub bottlenecks: Vec<String>,
}

/// Item -> index of the first recipe producing it.
fn producers(f: &Factory) -> BTreeMap<&str, usize> {
    let mut m = BTreeMap::new();
    for (i, r) in f.recipes.iter().enumerate() {
        for o in r.outputs.keys() {
            m.entry(o.as_str()).or_insert(i);
        }
    }
    m
}

/// Topological order of items reachable from the targets (consumers first),
/// or the item cycle found.
pub fn topo(f: &Factory) -> std::result::Result<Vec<String>, Vec<String>> {
    let prod = producers(f);
    let mut state: BTreeMap<String, u8> = BTreeMap::new();
    let mut order = Vec::new();
    fn visit(
        item: &str,
        f: &Factory,
        prod: &BTreeMap<&str, usize>,
        state: &mut BTreeMap<String, u8>,
        order: &mut Vec<String>,
        path: &mut Vec<String>,
    ) -> std::result::Result<(), Vec<String>> {
        match state.get(item) {
            Some(2) => return Ok(()),
            Some(1) => {
                let start = path.iter().position(|p| p == item).unwrap_or(0);
                let mut cyc = path[start..].to_vec();
                cyc.push(item.to_string());
                return Err(cyc);
            }
            _ => {}
        }
        state.insert(item.to_string(), 1);
        path.push(item.to_string());
        if let Some(&ri) = prod.get(item) {
            for inp in f.recipes[ri].inputs.keys() {
                visit(inp, f, prod, state, order, path)?;
            }
        }
        path.pop();
        state.insert(item.to_string(), 2);
        order.push(item.to_string());
        Ok(())
    }
    for t in f.targets.keys() {
        visit(t, f, &prod, &mut state, &mut order, &mut Vec::new())?;
    }
    order.reverse();
    Ok(order)
}

pub fn solve(f: &Factory) -> Result<std::result::Result<ProdReport, Vec<String>>> {
    for r in &f.recipes {
        if r.time_s == 0 || r.outputs.values().any(|&v| v == 0) || r.outputs.is_empty() {
            return Err(GaError::Invalid(format!(
                "recipe {}: time_s and outputs must be > 0",
                r.name
            )));
        }
    }
    let order = match topo(f) {
        Ok(o) => o,
        Err(cycle) => return Ok(Err(cycle)),
    };
    let prod = producers(f);
    let mut demand: BTreeMap<String, Q> = BTreeMap::new();
    for (k, v) in &f.targets {
        demand.insert(k.clone(), Q::parse(v)?);
    }
    let mut supply: BTreeMap<String, Q> = BTreeMap::new();
    let mut runs: BTreeMap<usize, Q> = BTreeMap::new(); // crafts per minute
    let mut raw = BTreeMap::new();
    for item in &order {
        let need = demand.get(item).copied().unwrap_or(Q::ZERO);
        let have = supply.get(item).copied().unwrap_or(Q::ZERO);
        let net = need - have;
        if !net.is_pos() {
            supply.insert(item.clone(), have - need);
            continue;
        }
        supply.insert(item.clone(), Q::ZERO);
        let Some(&ri) = prod.get(item.as_str()) else {
            raw.insert(item.clone(), net);
            continue;
        };
        let r = &f.recipes[ri];
        let rate = net / Q::int(r.outputs[item] as i128);
        *runs.entry(ri).or_insert(Q::ZERO) = runs.get(&ri).copied().unwrap_or(Q::ZERO) + rate;
        for (o, &amt) in &r.outputs {
            if o != item {
                let s = supply.get(o).copied().unwrap_or(Q::ZERO);
                supply.insert(o.clone(), s + rate * Q::int(amt as i128));
            }
        }
        for (i, &amt) in &r.inputs {
            let d = demand.get(i).copied().unwrap_or(Q::ZERO);
            demand.insert(i.clone(), d + rate * Q::int(amt as i128));
        }
    }
    let mut lines = Vec::new();
    let (mut power, mut workers) = (0.0, 0i128);
    let mut bottlenecks = Vec::new();
    for (&ri, &rate) in &runs {
        let r = &f.recipes[ri];
        let exact = rate * Q::new(r.time_s as i128, 60);
        let n = exact.ceil();
        power += exact.to_f64() * r.power_kw as f64;
        workers += n * r.workers as i128;
        let util = exact.to_f64() / n.max(1) as f64;
        lines.push(Line {
            recipe: r.name.clone(),
            building: r.building.clone(),
            exact_buildings: exact.to_string(),
            buildings: n,
            utilization: util,
        });
    }
    for (k, v) in &raw {
        if let Some(cap) = f.raw_supply.get(k) {
            let cap = Q::parse(cap)?;
            if *v > cap {
                bottlenecks.push(format!(
                    "raw {k}: need {v}/min but only {cap}/min available"
                ));
            }
        }
    }
    if let Some(p) = f.max_power_kw {
        if power > p as f64 + 1e-9 {
            bottlenecks.push(format!("power {power:.1} kW exceeds budget {p} kW"));
        }
    }
    if let Some(w) = f.max_workers {
        if workers > w as i128 {
            bottlenecks.push(format!("workforce {workers} exceeds budget {w}"));
        }
    }
    if let Some(l) = lines
        .iter()
        .filter(|l| l.utilization < 0.5)
        .min_by(|a, b| a.utilization.total_cmp(&b.utilization))
    {
        bottlenecks.push(format!(
            "note: {} runs at {:.0}% utilization (rounding waste)",
            l.recipe,
            l.utilization * 100.0
        ));
    }
    let surplus = supply
        .into_iter()
        .filter(|(_, v)| v.is_pos())
        .map(|(k, v)| (k, v.to_string()))
        .collect();
    Ok(Ok(ProdReport {
        lines,
        raw_per_min: raw.into_iter().map(|(k, v)| (k, v.to_string())).collect(),
        surplus_per_min: surplus,
        power_kw: power,
        workers,
        bottlenecks,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory(extra: &str) -> Factory {
        let text = format!(
            r#"
targets = {{ lamp = "6" }}
{extra}
[[recipes]]
name = "smelt"
building = "kiln"
time_s = 4
inputs = {{ sand = 2 }}
outputs = {{ glass = 1, slag = 1 }}
power_kw = 10
[[recipes]]
name = "assemble"
building = "bench"
time_s = 15
inputs = {{ glass = 2, wick = 1 }}
outputs = {{ lamp = 1 }}
workers = 2
[[recipes]]
name = "spin"
building = "wheel"
time_s = 20
outputs = {{ wick = 2 }}
"#
        );
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn rational_ops() {
        assert_eq!(Q::parse("2.5").unwrap(), Q::new(5, 2));
        assert_eq!(Q::parse("10/4").unwrap(), Q::new(5, 2));
        assert_eq!(Q::new(7, 3).ceil(), 3);
        assert_eq!(Q::new(6, 3).ceil(), 2);
        assert_eq!(Q::new(1, 3) + Q::new(1, 6), Q::new(1, 2));
    }

    #[test]
    fn exact_building_counts() {
        let r = solve(&factory("")).unwrap().unwrap();
        // 6 lamps/min * 15s / 60 = 3/2 benches; 12 glass/min * 4/60 = 4/5 kilns
        let get = |n: &str| r.lines.iter().find(|l| l.recipe == n).unwrap().clone();
        assert_eq!(get("assemble").exact_buildings, "3/2");
        assert_eq!(get("smelt").exact_buildings, "4/5");
        assert_eq!(get("spin").exact_buildings, "1");
        assert_eq!(r.raw_per_min["sand"], "24");
        assert_eq!(r.surplus_per_min["slag"], "12");
        assert_eq!(r.workers, 4);
    }

    #[test]
    fn raw_bottleneck_and_cycle() {
        let f = factory("raw_supply = { sand = \"20\" }");
        let r = solve(&f).unwrap().unwrap();
        assert!(r.bottlenecks.iter().any(|b| b.contains("sand")));
        let mut c = factory("");
        c.recipes[0].inputs.insert("lamp".into(), 1);
        assert!(solve(&c).unwrap().is_err());
    }
}
