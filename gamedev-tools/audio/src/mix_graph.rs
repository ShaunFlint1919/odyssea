//! Mixer bus-graph validation: structure (unknown references, cycles, orphans),
//! worst-case gain staging and ducking/sidechain sanity.

use crate::common::{db_to_lin, lin_to_db};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum SumMode {
    /// Worst case: all inputs peak in phase (amplitudes add).
    Coherent,
    /// Uncorrelated inputs (powers add) – a realistic estimate.
    #[default]
    Power,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixGraph {
    #[serde(default = "default_master")]
    pub master: String,
    /// Required margin below 0 dBFS at every bus output.
    #[serde(default = "default_headroom")]
    pub headroom_db: f64,
    #[serde(default)]
    pub sum: SumMode,
    #[serde(default, rename = "bus")]
    pub buses: Vec<Bus>,
    #[serde(default, rename = "send")]
    pub sends: Vec<Send>,
    #[serde(default, rename = "source")]
    pub sources: Vec<Source>,
    #[serde(default, rename = "duck")]
    pub ducks: Vec<Duck>,
}

fn default_master() -> String {
    "master".into()
}
fn default_headroom() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bus {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub gain_db: f64,
    /// A limiter caps the bus output at this level (dBFS).
    #[serde(default)]
    pub limiter_db: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub pre_fader: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub name: String,
    pub bus: String,
    pub peak_db: f64,
    #[serde(default = "one")]
    pub voices: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Duck {
    pub target: String,
    pub sidechain: String,
    pub amount_db: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub error: bool,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BusLevel {
    pub bus: String,
    pub input_peak_db: Option<f64>,
    pub output_peak_db: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub levels: Vec<BusLevel>,
    /// Processing order (children before parents) when the graph is acyclic.
    pub order: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        !self.findings.iter().any(|f| f.error)
    }
}

/// Validate the graph and compute worst-case levels.
pub fn analyze(g: &MixGraph) -> Report {
    let mut findings = Vec::new();
    let mut add = |error, code, message: String| {
        findings.push(Finding {
            error,
            code,
            message,
        })
    };
    let mut idx: HashMap<&str, usize> = HashMap::new();
    for (i, b) in g.buses.iter().enumerate() {
        if idx.insert(b.name.as_str(), i).is_some() {
            add(
                true,
                "duplicate_bus",
                format!("bus '{}' defined twice", b.name),
            );
        }
    }
    let n = g.buses.len();
    let master = idx.get(g.master.as_str()).copied();
    if master.is_none() {
        add(
            true,
            "no_master",
            format!("master bus '{}' is not defined", g.master),
        );
    }
    // Edges: (from, to, linear gain, pre_fader).
    let mut edges: Vec<(usize, usize, f64, bool)> = Vec::new();
    for b in &g.buses {
        let from = idx[b.name.as_str()];
        match (&b.parent, Some(from) == master) {
            (Some(p), true) => add(
                true,
                "master_has_parent",
                format!("master bus routes to '{p}'"),
            ),
            (Some(p), false) => match idx.get(p.as_str()) {
                Some(&to) => edges.push((from, to, 1.0, false)),
                None => add(
                    true,
                    "unknown_bus",
                    format!("bus '{}' routes to unknown parent '{p}'", b.name),
                ),
            },
            (None, false) => add(
                true,
                "orphan_bus",
                format!("bus '{}' has no parent and is not the master", b.name),
            ),
            (None, true) => {}
        }
    }
    for s in &g.sends {
        match (idx.get(s.from.as_str()), idx.get(s.to.as_str())) {
            (Some(&f), Some(&t)) => edges.push((f, t, db_to_lin(s.gain_db), s.pre_fader)),
            _ => add(
                true,
                "unknown_bus",
                format!("send '{}' -> '{}' references an unknown bus", s.from, s.to),
            ),
        }
    }
    let mut src_in = vec![Vec::new(); n];
    for s in &g.sources {
        match idx.get(s.bus.as_str()) {
            Some(&b) => src_in[b].push(
                db_to_lin(s.peak_db) * {
                    match g.sum {
                        SumMode::Coherent => s.voices as f64,
                        SumMode::Power => (s.voices as f64).sqrt(),
                    }
                },
            ),
            None => add(
                true,
                "unknown_bus",
                format!("source '{}' plays on unknown bus '{}'", s.name, s.bus),
            ),
        }
        if s.voices == 0 {
            add(
                false,
                "zero_voices",
                format!("source '{}' has 0 voices", s.name),
            );
        }
    }
    // Kahn topological sort.
    let mut indeg = vec![0usize; n];
    for e in &edges {
        indeg[e.1] += 1;
    }
    let mut queue: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(i) = queue.pop() {
        order.push(i);
        for e in edges.iter().filter(|e| e.0 == i) {
            indeg[e.1] -= 1;
            if indeg[e.1] == 0 {
                queue.push(e.1);
            }
        }
    }
    let acyclic = order.len() == n;
    if !acyclic {
        let stuck: Vec<&str> = (0..n)
            .filter(|&i| indeg[i] > 0)
            .map(|i| g.buses[i].name.as_str())
            .collect();
        add(
            true,
            "cycle",
            format!("routing cycle through: {}", stuck.join(" -> ")),
        );
    }
    // Reachability of master (reverse search along edges).
    if let Some(m) = master {
        let mut reach = vec![false; n];
        reach[m] = true;
        let mut changed = true;
        while changed {
            changed = false;
            for e in &edges {
                if reach[e.1] && !reach[e.0] {
                    reach[e.0] = true;
                    changed = true;
                }
            }
        }
        for (i, r) in reach.iter().enumerate() {
            if !r && g.buses[i].parent.is_some() {
                add(
                    true,
                    "unreachable",
                    format!("bus '{}' never reaches the master", g.buses[i].name),
                );
            }
        }
    }
    for (i, inputs) in src_in.iter().enumerate() {
        if Some(i) != master && inputs.is_empty() && !edges.iter().any(|e| e.1 == i) {
            add(
                false,
                "unused_bus",
                format!("bus '{}' has no sources and no inputs", g.buses[i].name),
            );
        }
    }
    // Gain staging.
    let mut levels = Vec::new();
    if acyclic {
        let mut acc: Vec<f64> = vec![0.0; n]; // linear sum (coherent) or power sum
        let combine = |acc: &mut f64, x: f64| match g.sum {
            SumMode::Coherent => *acc += x,
            SumMode::Power => *acc += x * x,
        };
        for (i, a) in acc.iter_mut().enumerate() {
            for &x in &src_in[i] {
                combine(a, x);
            }
        }
        let mut out = vec![0.0f64; n];
        for &i in &order {
            let input = match g.sum {
                SumMode::Coherent => acc[i],
                SumMode::Power => acc[i].sqrt(),
            };
            let b = &g.buses[i];
            let mut o = input * db_to_lin(b.gain_db);
            if let Some(l) = b.limiter_db {
                o = o.min(db_to_lin(l));
            }
            out[i] = o;
            for e in edges.iter().filter(|e| e.0 == i) {
                let level = if e.3 { input } else { o } * e.2;
                combine(&mut acc[e.1], level);
            }
            let out_db = lin_to_db(o);
            if out_db > -g.headroom_db {
                add(
                    true,
                    "clip",
                    format!(
                        "bus '{}' can peak at {:+.2} dBFS (limit {:+.2})",
                        b.name, out_db, -g.headroom_db
                    ),
                );
            }
            levels.push(BusLevel {
                bus: b.name.clone(),
                input_peak_db: crate::common::finite(lin_to_db(input)),
                output_peak_db: crate::common::finite(out_db),
            });
        }
    }
    // Ducking.
    let feeds = |from: usize, to: usize| -> bool {
        let mut stack = vec![from];
        let mut seen = vec![false; n];
        while let Some(i) = stack.pop() {
            if i == to {
                return true;
            }
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            stack.extend(edges.iter().filter(|e| e.0 == i).map(|e| e.1));
        }
        false
    };
    for d in &g.ducks {
        let (t, s) = (idx.get(d.target.as_str()), idx.get(d.sidechain.as_str()));
        let (Some(&t), Some(&s)) = (t, s) else {
            add(
                true,
                "unknown_bus",
                format!(
                    "duck '{}' <- '{}' references an unknown bus",
                    d.target, d.sidechain
                ),
            );
            continue;
        };
        if t == s {
            add(
                true,
                "self_duck",
                format!("bus '{}' ducks itself", d.target),
            );
        } else if acyclic && feeds(s, t) {
            add(
                true,
                "duck_feedback",
                format!(
                    "sidechain '{}' feeds target '{}': ducking would pump its own trigger",
                    d.sidechain, d.target
                ),
            );
        }
        if !(0.0..=60.0).contains(&d.amount_db) || d.amount_db == 0.0 {
            add(
                true,
                "duck_amount",
                format!(
                    "duck '{}' amount {} dB must be within (0, 60]",
                    d.target, d.amount_db
                ),
            );
        }
        if t != s
            && g.ducks
                .iter()
                .any(|o| o.target == d.sidechain && o.sidechain == d.target)
        {
            add(
                false,
                "mutual_duck",
                format!("'{}' and '{}' duck each other", d.target, d.sidechain),
            );
        }
    }
    Report {
        findings,
        levels,
        order: if acyclic {
            order.iter().map(|&i| g.buses[i].name.clone()).collect()
        } else {
            Vec::new()
        },
    }
}

/// Graphviz rendering of the graph.
pub fn to_dot(g: &MixGraph) -> String {
    let mut s = String::from("digraph mix {\n  rankdir=LR;\n");
    for b in &g.buses {
        s += &format!(
            "  \"{}\" [shape=box,label=\"{}\\n{:+.1} dB\"];\n",
            b.name, b.name, b.gain_db
        );
        if let Some(p) = &b.parent {
            s += &format!("  \"{}\" -> \"{}\";\n", b.name, p);
        }
    }
    for x in &g.sends {
        s += &format!(
            "  \"{}\" -> \"{}\" [style=dashed,label=\"send {:+.1}\"];\n",
            x.from, x.to, x.gain_db
        );
    }
    for x in &g.sources {
        s += &format!(
            "  \"src:{}\" [shape=ellipse,label=\"{} x{}\"];\n  \"src:{}\" -> \"{}\";\n",
            x.name, x.name, x.voices, x.name, x.bus
        );
    }
    for d in &g.ducks {
        s += &format!(
            "  \"{}\" -> \"{}\" [color=red,style=dotted,label=\"duck {} dB\"];\n",
            d.sidechain, d.target, d.amount_db
        );
    }
    s + "}\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> MixGraph {
        toml::from_str(s).unwrap()
    }

    const GOOD: &str = r#"
[[bus]]
name = "master"
[[bus]]
name = "sfx"
parent = "master"
gain_db = -6
[[bus]]
name = "music"
parent = "master"
gain_db = -6
[[bus]]
name = "reverb"
parent = "master"
gain_db = -6
[[send]]
from = "sfx"
to = "reverb"
gain_db = -10
[[source]]
name = "guns"
bus = "sfx"
peak_db = -12
voices = 4
[[source]]
name = "track"
bus = "music"
peak_db = -6
[[duck]]
target = "music"
sidechain = "sfx"
amount_db = 6
"#;

    #[test]
    fn good_graph_passes_with_levels() {
        let r = analyze(&parse(GOOD));
        assert!(r.ok(), "{:?}", r.findings);
        assert_eq!(r.order.last().unwrap(), "master");
        let sfx = r.levels.iter().find(|l| l.bus == "sfx").unwrap();
        // 4 voices at -12 dB, power sum => -6 dB in, -12 dB out.
        assert!((sfx.input_peak_db.unwrap() + 5.98).abs() < 0.05);
    }

    #[test]
    fn detects_cycle_unknown_clip_and_duck_feedback() {
        let bad = GOOD.replace("to = \"reverb\"", "to = \"master\"").replace("voices = 4", "voices = 64")
            + "\n[[send]]\nfrom = \"reverb\"\nto = \"ghost\"\n[[duck]]\ntarget = \"master\"\nsidechain = \"sfx\"\namount_db = 3\n";
        let r = analyze(&parse(&bad));
        let codes: Vec<&str> = r.findings.iter().map(|f| f.code).collect();
        assert!(
            codes.contains(&"unknown_bus")
                && codes.contains(&"clip")
                && codes.contains(&"duck_feedback"),
            "{codes:?}"
        );
        let cyc = parse("[[bus]]\nname=\"master\"\n[[bus]]\nname=\"a\"\nparent=\"b\"\n[[bus]]\nname=\"b\"\nparent=\"a\"\n");
        let r = analyze(&cyc);
        assert!(r.findings.iter().any(|f| f.code == "cycle"));
        assert!(!r.ok());
    }
}
