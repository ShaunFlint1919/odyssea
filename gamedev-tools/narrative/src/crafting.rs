//! Crafting recipe graph checker: unknown inputs, cycles, unobtainable items,
//! cheapest raw cost per item and the cheapest recipe tree.

use crate::common::{sccs, Diag, FxBuild, Locator};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Deserialize)]
pub struct Resource {
    pub id: String,
    /// Cost of one unit gathered/bought raw.
    pub cost: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recipe {
    pub id: String,
    pub output: String,
    #[serde(default = "one")]
    pub qty: u32,
    pub inputs: BTreeMap<String, u32>,
    #[serde(default)]
    pub station: String,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct CraftFile {
    #[serde(default, rename = "resource")]
    pub resources: Vec<Resource>,
    #[serde(default, rename = "recipe")]
    pub recipes: Vec<Recipe>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemCost {
    pub item: String,
    pub cost: Option<f64>,
    pub best_recipe: Option<String>,
    pub raw: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CraftReport {
    pub items: Vec<ItemCost>,
}

/// Format a quantity: integers plainly, fractions with two decimals.
pub fn qty(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 {
        format!("{}", n.round())
    } else {
        format!("{n:.2}")
    }
}

pub struct Graph<'a> {
    pub cf: &'a CraftFile,
    pub cost: HashMap<&'a str, f64>,
    pub best: HashMap<&'a str, &'a Recipe>,
}

impl<'a> Graph<'a> {
    /// Cheapest cost per item: Bellman-Ford style relaxation until a fixpoint.
    pub fn build(cf: &'a CraftFile) -> Self {
        let mut cost: HashMap<&str, f64> = cf
            .resources
            .iter()
            .map(|r| (r.id.as_str(), r.cost))
            .collect();
        let mut best: HashMap<&str, &Recipe> = HashMap::new();
        for _ in 0..=cf.recipes.len() + 1 {
            let mut changed = false;
            for r in &cf.recipes {
                let total: Option<f64> = r
                    .inputs
                    .iter()
                    .map(|(i, q)| cost.get(i.as_str()).map(|c| c * *q as f64))
                    .sum();
                if let Some(t) = total {
                    let unit = t / r.qty.max(1) as f64;
                    if cost.get(r.output.as_str()).is_none_or(|c| unit < c - 1e-9) {
                        cost.insert(&r.output, unit);
                        best.insert(&r.output, r);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        Graph { cf, cost, best }
    }

    /// Raw resources consumed to make `n` units of `item` along the cheapest recipes.
    pub fn raw(&self, item: &str, n: f64, out: &mut BTreeMap<String, f64>, depth: usize) {
        if depth > 64 {
            return;
        }
        match self.best.get(item) {
            Some(r) => {
                let crafts = n / r.qty.max(1) as f64;
                for (i, q) in &r.inputs {
                    self.raw(i, crafts * *q as f64, out, depth + 1);
                }
            }
            None => *out.entry(item.to_string()).or_default() += n,
        }
    }

    /// Index of the cheapest-recipe DAG for repeated [`Graph::raw`] queries.
    fn raw_index(&self) -> RawIndex<'a> {
        let mut ids: HashMap<&'a str, usize, FxBuild> = HashMap::default();
        let mut names: Vec<&'a str> = Vec::new();
        fn id_of<'a>(
            ids: &mut HashMap<&'a str, usize, FxBuild>,
            names: &mut Vec<&'a str>,
            n: &'a str,
        ) -> usize {
            *ids.entry(n).or_insert_with(|| {
                names.push(n);
                names.len() - 1
            })
        }
        let mut recipes: Vec<(&'a str, &'a Recipe)> =
            self.best.iter().map(|(k, r)| (*k, *r)).collect();
        recipes.sort_unstable_by_key(|(k, _)| *k);
        let mut nodes: Vec<Option<RawNode>> = Vec::new();
        for (item, r) in recipes {
            let id = id_of(&mut ids, &mut names, item);
            let children = r
                .inputs
                .iter()
                .map(|(i, q)| (id_of(&mut ids, &mut names, i), *q as f64))
                .collect();
            if nodes.len() <= id {
                nodes.resize(id + 1, None);
            }
            nodes[id] = Some((r.qty.max(1) as f64, children));
        }
        nodes.resize(names.len(), None);
        RawIndex {
            acc: vec![0.0; names.len()],
            seen: vec![false; names.len()],
            touched: Vec::new(),
            ids,
            names,
            nodes,
        }
    }

    /// Indented cheapest-recipe tree for `item`.
    pub fn tree(&self, item: &str, n: f64, indent: usize, out: &mut String) {
        let cost = self
            .cost
            .get(item)
            .map_or("unobtainable".to_string(), |c| format!("{:.2}", c * n));
        match self.best.get(item) {
            Some(r) if indent < 64 => {
                let station = if r.station.is_empty() {
                    String::new()
                } else {
                    format!(" @{}", r.station)
                };
                out.push_str(&format!(
                    "{:w$}{item} x{} = {cost}  [{}{station}]\n",
                    "",
                    qty(n),
                    r.id,
                    w = indent * 2
                ));
                let crafts = n / r.qty.max(1) as f64;
                for (i, q) in &r.inputs {
                    self.tree(i, crafts * *q as f64, indent + 1, out);
                }
            }
            _ => out.push_str(&format!(
                "{:w$}{item} x{} = {cost}  (raw)\n",
                "",
                qty(n),
                w = indent * 2
            )),
        }
    }
}

/// A crafted node of the raw-breakdown index: (recipe output qty,
/// [(input node, input qty)]).
type RawNode = (f64, Vec<(usize, f64)>);

/// [`Graph::raw`] over integer node ids: the same traversal order and the
/// same arithmetic, without per-node string hashing or per-leaf allocation.
struct RawIndex<'a> {
    ids: HashMap<&'a str, usize, FxBuild>,
    names: Vec<&'a str>,
    /// per node: (recipe output qty, [(input node, input qty)]) or a leaf
    nodes: Vec<Option<RawNode>>,
    acc: Vec<f64>,
    seen: Vec<bool>,
    touched: Vec<usize>,
}

impl RawIndex<'_> {
    fn raw(&mut self, item: &str, n: f64, out: &mut BTreeMap<String, f64>) {
        match self.ids.get(item) {
            Some(&id) => self.walk(id, n, 0),
            // no recipe and never an input: a leaf of its own
            None => {
                *out.entry(item.to_string()).or_default() += n;
                return;
            }
        }
        for id in self.touched.drain(..) {
            out.insert(self.names[id].to_string(), self.acc[id]);
            self.seen[id] = false;
        }
    }

    fn walk(&mut self, id: usize, n: f64, depth: usize) {
        if depth > 64 {
            return;
        }
        let Some((qty, len)) = self.nodes[id].as_ref().map(|(q, ch)| (*q, ch.len())) else {
            if !self.seen[id] {
                self.seen[id] = true;
                self.acc[id] = 0.0;
                self.touched.push(id);
            }
            self.acc[id] += n;
            return;
        };
        let crafts = n / qty;
        for k in 0..len {
            let (c, q) = self.nodes[id].as_ref().map_or((0, 0.0), |(_, ch)| ch[k]);
            self.walk(c, crafts * q, depth + 1);
        }
    }
}

pub fn check(
    cf: &CraftFile,
    allow_cycles: bool,
    file: &str,
    text: &str,
) -> (CraftReport, Vec<Diag>) {
    let mut d = Vec::new();
    let loc = Locator::new(text);
    let res: BTreeSet<&str> = cf.resources.iter().map(|r| r.id.as_str()).collect();
    let produced: BTreeSet<&str> = cf.recipes.iter().map(|r| r.output.as_str()).collect();
    let mut seen = BTreeSet::new();
    for r in &cf.resources {
        if r.cost < 0.0 {
            d.push(
                Diag::error("R001", format!("resource '{}' has negative cost", r.id))
                    .at(file, loc.find("id", &r.id)),
            );
        }
        if produced.contains(r.id.as_str()) {
            d.push(
                Diag::warning("R002", format!("resource '{}' is also crafted", r.id))
                    .at(file, loc.find("id", &r.id)),
            );
        }
    }
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for r in &cf.recipes {
        let line = loc.find("id", &r.id);
        if !seen.insert(r.id.as_str()) {
            d.push(Diag::error("R003", format!("duplicate recipe id '{}'", r.id)).at(file, line));
        }
        if r.inputs.is_empty() || r.qty == 0 {
            d.push(
                Diag::error(
                    "R004",
                    format!("recipe '{}' needs inputs and qty >= 1", r.id),
                )
                .at(file, line),
            );
        }
        for (i, q) in &r.inputs {
            used.insert(i);
            if !res.contains(i.as_str()) && !produced.contains(i.as_str()) {
                d.push(
                    Diag::error("R005", format!("recipe '{}' uses unknown item '{i}'", r.id))
                        .at(file, line),
                );
            }
            if *q == 0 {
                d.push(
                    Diag::warning("R006", format!("recipe '{}' input '{i}' has qty 0", r.id))
                        .at(file, line),
                );
            }
            if *i == r.output {
                d.push(
                    Diag::error("R007", format!("recipe '{}' consumes its own output", r.id))
                        .at(file, line),
                );
            }
        }
    }
    for r in &res {
        if !used.contains(r) {
            d.push(
                Diag::warning("R008", format!("resource '{r}' is not used by any recipe"))
                    .at(file, loc.find("id", r)),
            );
        }
    }
    // Cycles over item -> input edges.
    let items: Vec<&str> = res
        .iter()
        .chain(produced.iter())
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let idx: HashMap<&str, usize> = items.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let mut adj = vec![Vec::new(); items.len()];
    for r in &cf.recipes {
        for i in r.inputs.keys() {
            if let (Some(&a), Some(&b)) = (idx.get(r.output.as_str()), idx.get(i.as_str())) {
                if a != b {
                    adj[a].push(b);
                }
            }
        }
    }
    for comp in sccs(items.len(), &adj) {
        if comp.len() > 1 {
            let mut names: Vec<&str> = comp.iter().map(|&i| items[i]).collect();
            names.sort();
            let msg = format!("recipe cycle between: {}", names.join(", "));
            let line = cf
                .recipes
                .iter()
                .find(|r| r.output == names[0])
                .and_then(|r| loc.find("id", &r.id));
            d.push(
                if allow_cycles {
                    Diag::warning("R009", msg)
                } else {
                    Diag::error("R009", msg)
                }
                .at(file, line),
            );
        }
    }
    let g = Graph::build(cf);
    let mut index = g.raw_index();
    let mut out = Vec::new();
    for item in &items {
        let cost = g.cost.get(item).copied();
        if cost.is_none() {
            let line = cf
                .recipes
                .iter()
                .find(|r| r.output == *item)
                .and_then(|r| loc.find("id", &r.id));
            d.push(
                Diag::error(
                    "R010",
                    format!("item '{item}' is unobtainable from base resources"),
                )
                .at(file, line),
            );
        }
        let mut raw = BTreeMap::new();
        if cost.is_some() {
            index.raw(item, 1.0, &mut raw);
        }
        out.push(ItemCost {
            item: item.to_string(),
            cost,
            best_recipe: g.best.get(item).map(|r| r.id.clone()),
            raw,
        });
    }
    (CraftReport { items: out }, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cf(src: &str) -> CraftFile {
        toml::from_str(src).unwrap()
    }

    const OK: &str = r#"
[[resource]]
id = "ore"
cost = 2.0
[[resource]]
id = "coal"
cost = 1.0
[[recipe]]
id = "smelt"
output = "ingot"
qty = 2
inputs = { ore = 3, coal = 1 }
[[recipe]]
id = "forge_blade"
output = "blade"
inputs = { ingot = 4 }
[[recipe]]
id = "forge_blade_cheap"
output = "blade"
inputs = { ore = 20 }
"#;

    #[test]
    fn cheapest_cost_and_raw_breakdown() {
        let c = cf(OK);
        let (r, d) = check(&c, false, "r.toml", OK);
        assert!(d.iter().all(|x| !x.is_error()), "{d:?}");
        let blade = r.items.iter().find(|i| i.item == "blade").unwrap();
        assert_eq!(blade.cost, Some(14.0));
        assert_eq!(blade.best_recipe.as_deref(), Some("forge_blade"));
        assert_eq!(blade.raw["ore"], 6.0);
        assert_eq!(blade.raw["coal"], 2.0);
        let mut t = String::new();
        Graph::build(&c).tree("blade", 1.0, 0, &mut t);
        assert!(t.contains("  ingot x4"));
    }

    #[test]
    fn cycles_and_unobtainable() {
        let src = format!("{OK}\n[[recipe]]\nid = \"a\"\noutput = \"x\"\ninputs = {{ y = 1 }}\n[[recipe]]\nid = \"b\"\noutput = \"y\"\ninputs = {{ x = 1 }}\n[[recipe]]\nid = \"c\"\noutput = \"z\"\ninputs = {{ moon = 1 }}\n");
        let (_, d) = check(&cf(&src), false, "r.toml", &src);
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert!(codes.contains(&"R009"));
        assert!(codes.contains(&"R005"));
        assert_eq!(codes.iter().filter(|c| **c == "R010").count(), 3);
    }
}
