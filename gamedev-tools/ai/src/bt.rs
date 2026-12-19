//! Behaviour trees: JSON loader, static validator and a deterministic tick simulator.

use crate::common::{parse_err, AiError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Success,
    Failure,
    Running,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Sequence,
    Selector,
    Parallel {
        success: usize,
    },
    Inverter,
    Succeeder,
    Failer,
    Repeat {
        count: u32,
    },
    Condition {
        key: String,
        op: String,
        value: Value,
    },
    Action {
        ticks: u32,
        result: Status,
        writes: Map<String, Value>,
    },
    Wait {
        ticks: u32,
    },
    Set {
        key: String,
        value: Value,
    },
    /// Placeholder for unknown node types (reported by the validator).
    Unknown(String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub kind: Kind,
    pub children: Vec<usize>,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// Keys provided by the game outside the tree (sensors etc.).
    pub external_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub severity: &'static str,
    pub node: String,
    pub message: String,
}

const OPS: &[&str] = &["eq", "ne", "lt", "le", "gt", "ge", "exists", "truthy"];

impl Tree {
    pub fn from_json(v: &Value) -> Result<Tree> {
        let root = v
            .get("root")
            .ok_or_else(|| parse_err("tree", "missing \"root\""))?;
        let external_keys = v
            .get("external_keys")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|k| k.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let mut t = Tree {
            nodes: Vec::new(),
            external_keys,
        };
        t.add(root, "root".into())?;
        Ok(t)
    }

    fn add(&mut self, v: &Value, path: String) -> Result<usize> {
        let o = v
            .as_object()
            .ok_or_else(|| parse_err(&path, "node must be an object"))?;
        let ty = o.get("type").and_then(Value::as_str).unwrap_or("<missing>");
        let s = |k: &str| {
            o.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let u = |k: &str, d: u64| o.get(k).and_then(Value::as_u64).unwrap_or(d);
        let name = o
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(ty)
            .to_string();
        let kind = match ty {
            "sequence" => Kind::Sequence,
            "selector" | "fallback" => Kind::Selector,
            "parallel" => Kind::Parallel {
                success: u("success", 1) as usize,
            },
            "inverter" => Kind::Inverter,
            "succeeder" => Kind::Succeeder,
            "failer" => Kind::Failer,
            "repeat" => Kind::Repeat {
                count: u("count", 1) as u32,
            },
            "condition" => Kind::Condition {
                key: s("key"),
                op: o
                    .get("op")
                    .and_then(Value::as_str)
                    .unwrap_or("truthy")
                    .into(),
                value: o.get("value").cloned().unwrap_or(Value::Null),
            },
            "action" => {
                let result = match o.get("result").and_then(Value::as_str).unwrap_or("success") {
                    "success" => Status::Success,
                    "failure" => Status::Failure,
                    r => {
                        return Err(parse_err(
                            &path,
                            format!("action result must be success|failure, got {r:?}"),
                        ))
                    }
                };
                Kind::Action {
                    ticks: u("ticks", 1).max(1) as u32,
                    result,
                    writes: o
                        .get("writes")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                }
            }
            "wait" => Kind::Wait {
                ticks: u("ticks", 1).max(1) as u32,
            },
            "set" => Kind::Set {
                key: s("key"),
                value: o.get("value").cloned().unwrap_or(Value::Bool(true)),
            },
            other => Kind::Unknown(other.to_string()),
        };
        let id = self.nodes.len();
        self.nodes.push(Node {
            name: name.clone(),
            kind,
            children: Vec::new(),
            path: path.clone(),
        });
        let mut kids = Vec::new();
        if let Some(arr) = o.get("children").and_then(Value::as_array) {
            for (i, c) in arr.iter().enumerate() {
                kids.push(self.add(c, format!("{path}/{i}"))?);
            }
        }
        if let Some(c) = o.get("child") {
            kids.push(self.add(c, format!("{path}/0"))?);
        }
        self.nodes[id].children = kids;
        Ok(id)
    }

    fn always(&self, n: usize, want: Status) -> bool {
        let node = &self.nodes[n];
        let other = if want == Status::Success {
            Status::Failure
        } else {
            Status::Success
        };
        let kids = &node.children;
        match &node.kind {
            Kind::Succeeder => want == Status::Success,
            Kind::Failer => want == Status::Failure,
            Kind::Set { .. } | Kind::Wait { .. } => want == Status::Success,
            Kind::Action { result, .. } => *result == want,
            Kind::Inverter => kids.len() == 1 && self.always(kids[0], other),
            Kind::Sequence if want == Status::Success => {
                !kids.is_empty() && kids.iter().all(|&c| self.always(c, want))
            }
            Kind::Sequence => kids.iter().any(|&c| self.always(c, want)),
            Kind::Selector if want == Status::Failure => {
                !kids.is_empty() && kids.iter().all(|&c| self.always(c, want))
            }
            Kind::Selector => kids.iter().any(|&c| self.always(c, want)),
            _ => false,
        }
    }

    /// Static checks. `extra_writes` are keys provided by a timeline or the game.
    pub fn validate(&self, extra_writes: &BTreeSet<String>) -> Vec<Issue> {
        let mut out = Vec::new();
        let mut err = |sev: &'static str, n: &Node, m: String| {
            out.push(Issue {
                severity: sev,
                node: format!("{} ({})", n.path, n.name),
                message: m,
            })
        };
        let mut reads: BTreeMap<String, String> = BTreeMap::new();
        let mut writes: BTreeSet<String> = extra_writes.clone();
        writes.extend(self.external_keys.iter().cloned());
        for n in &self.nodes {
            let k = n.children.len();
            match &n.kind {
                Kind::Unknown(t) => err("error", n, format!("unknown node type {t:?}")),
                Kind::Sequence | Kind::Selector if k == 0 => {
                    err("error", n, "composite has no children".into())
                }
                Kind::Parallel { success } => {
                    if k == 0 {
                        err("error", n, "parallel has no children".into());
                    } else if *success == 0 || *success > k {
                        err(
                            "error",
                            n,
                            format!("success threshold {success} outside 1..={k}"),
                        );
                    }
                }
                Kind::Inverter | Kind::Succeeder | Kind::Failer | Kind::Repeat { .. } if k != 1 => {
                    err(
                        "error",
                        n,
                        format!("decorator needs exactly 1 child, has {k}"),
                    )
                }
                Kind::Condition { .. }
                | Kind::Action { .. }
                | Kind::Wait { .. }
                | Kind::Set { .. }
                    if k != 0 =>
                {
                    err("error", n, "leaf node has children".into())
                }
                _ => {}
            }
            match &n.kind {
                Kind::Condition { key, op, .. } => {
                    if key.is_empty() {
                        err("error", n, "condition without \"key\"".into());
                    }
                    if !OPS.contains(&op.as_str()) {
                        err(
                            "error",
                            n,
                            format!("unknown op {op:?} (expected one of {OPS:?})"),
                        );
                    }
                    reads.entry(key.clone()).or_insert_with(|| n.path.clone());
                }
                Kind::Set { key, .. } => {
                    if key.is_empty() {
                        err("error", n, "set without \"key\"".into());
                    }
                    writes.insert(key.clone());
                }
                Kind::Action { writes: w, .. } => writes.extend(w.keys().cloned()),
                _ => {}
            }
            // Unreachable siblings.
            let stop = match n.kind {
                Kind::Selector => Some(Status::Success),
                Kind::Sequence => Some(Status::Failure),
                _ => None,
            };
            if let Some(stop) = stop {
                if let Some(pos) = n.children.iter().position(|&c| self.always(c, stop)) {
                    for &c in &n.children[pos + 1..] {
                        let cn = &self.nodes[c];
                        let why = if stop == Status::Success {
                            "succeeds"
                        } else {
                            "fails"
                        };
                        let blocker = &self.nodes[n.children[pos]].name;
                        err(
                            "error",
                            cn,
                            format!("unreachable: earlier sibling {blocker:?} always {why}"),
                        );
                    }
                }
            }
        }
        for (key, path) in &reads {
            if !key.is_empty() && !writes.contains(key) {
                out.push(Issue {
                    severity: "error",
                    node: path.clone(),
                    message: format!("blackboard key {key:?} is read but never written"),
                });
            }
        }
        for key in writes.difference(&reads.keys().cloned().collect()) {
            if !extra_writes.contains(key) && !self.external_keys.contains(key) {
                out.push(Issue {
                    severity: "warning",
                    node: "root".into(),
                    message: format!("blackboard key {key:?} is written but never read"),
                });
            }
        }
        out
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_bool().map(|b| b as u8 as f64))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

pub fn eval_condition(bb: &Map<String, Value>, key: &str, op: &str, value: &Value) -> bool {
    let cur = bb.get(key);
    let cmp = |f: fn(f64, f64) -> bool| match (cur.and_then(num), num(value)) {
        (Some(a), Some(b)) => f(a, b),
        _ => false,
    };
    match op {
        "exists" => cur.is_some_and(|v| !v.is_null()),
        "truthy" => truthy(cur),
        "eq" => {
            cur.is_some_and(|c| c == value || num(c).zip(num(value)).is_some_and(|(a, b)| a == b))
        }
        "ne" => {
            !cur.is_some_and(|c| c == value || num(c).zip(num(value)).is_some_and(|(a, b)| a == b))
        }
        "lt" => cmp(|a, b| a < b),
        "le" => cmp(|a, b| a <= b),
        "gt" => cmp(|a, b| a > b),
        "ge" => cmp(|a, b| a >= b),
        _ => false,
    }
}

/// Deterministic tick simulator with per-node memory (memory sequences/selectors).
pub struct Sim<'t> {
    tree: &'t Tree,
    cursor: Vec<u32>,
    progress: Vec<u32>,
    done: Vec<Option<Status>>,
    pub bb: Map<String, Value>,
    pub trace: Vec<usize>,
}

impl<'t> Sim<'t> {
    pub fn new(tree: &'t Tree, bb: Map<String, Value>) -> Self {
        let n = tree.nodes.len();
        Sim {
            tree,
            cursor: vec![0; n],
            progress: vec![0; n],
            done: vec![None; n],
            bb,
            trace: Vec::with_capacity(16),
        }
    }

    pub fn tick(&mut self) -> Status {
        self.trace.clear();
        self.run(0)
    }

    fn run(&mut self, n: usize) -> Status {
        let tree = self.tree;
        let node = &tree.nodes[n];
        match &node.kind {
            Kind::Sequence | Kind::Selector => {
                let cont = if matches!(node.kind, Kind::Sequence) {
                    Status::Success
                } else {
                    Status::Failure
                };
                while (self.cursor[n] as usize) < node.children.len() {
                    let st = self.run(node.children[self.cursor[n] as usize]);
                    if st == Status::Running {
                        return st;
                    }
                    if st != cont {
                        self.cursor[n] = 0;
                        return st;
                    }
                    self.cursor[n] += 1;
                }
                self.cursor[n] = 0;
                cont
            }
            Kind::Parallel { success } => {
                let (mut ok, mut bad) = (0, 0);
                for &c in &node.children {
                    let st = match self.done[c] {
                        Some(s) => s,
                        None => {
                            let s = self.run(c);
                            if s != Status::Running {
                                self.done[c] = Some(s);
                            }
                            s
                        }
                    };
                    match st {
                        Status::Success => ok += 1,
                        Status::Failure => bad += 1,
                        Status::Running => {}
                    }
                }
                let res = if ok >= *success {
                    Status::Success
                } else if bad > node.children.len().saturating_sub(*success) {
                    Status::Failure
                } else {
                    Status::Running
                };
                if res != Status::Running {
                    for &c in &node.children {
                        self.done[c] = None;
                    }
                }
                res
            }
            Kind::Inverter => match node.children.first().map(|&c| self.run(c)) {
                Some(Status::Success) => Status::Failure,
                Some(Status::Failure) => Status::Success,
                _ => Status::Running,
            },
            Kind::Succeeder | Kind::Failer => {
                let target = if matches!(node.kind, Kind::Succeeder) {
                    Status::Success
                } else {
                    Status::Failure
                };
                match node.children.first().map(|&c| self.run(c)) {
                    Some(Status::Running) => Status::Running,
                    _ => target,
                }
            }
            Kind::Repeat { count } => {
                let Some(&c) = node.children.first() else {
                    return Status::Failure;
                };
                match self.run(c) {
                    Status::Running => Status::Running,
                    Status::Failure => {
                        self.progress[n] = 0;
                        Status::Failure
                    }
                    Status::Success => {
                        self.progress[n] += 1;
                        if self.progress[n] >= *count {
                            self.progress[n] = 0;
                            Status::Success
                        } else {
                            Status::Running
                        }
                    }
                }
            }
            Kind::Condition { key, op, value } => {
                self.trace.push(n);
                if eval_condition(&self.bb, key, op, value) {
                    Status::Success
                } else {
                    Status::Failure
                }
            }
            Kind::Action {
                ticks,
                result,
                writes,
            } => {
                self.trace.push(n);
                self.progress[n] += 1;
                if self.progress[n] < *ticks {
                    return Status::Running;
                }
                self.progress[n] = 0;
                for (k, v) in writes {
                    self.bb.insert(k.clone(), v.clone());
                }
                *result
            }
            Kind::Wait { ticks } => {
                self.trace.push(n);
                self.progress[n] += 1;
                if self.progress[n] < *ticks {
                    return Status::Running;
                }
                self.progress[n] = 0;
                Status::Success
            }
            Kind::Set { key, value } => {
                self.trace.push(n);
                self.bb.insert(key.clone(), value.clone());
                Status::Success
            }
            Kind::Unknown(_) => Status::Failure,
        }
    }

    /// Name of the last leaf ticked this frame (the "active" behaviour).
    pub fn active(&self) -> Option<&str> {
        self.trace.last().map(|&n| self.tree.nodes[n].name.as_str())
    }
}

#[derive(Debug, Deserialize)]
pub struct Timeline {
    pub ticks: u32,
    #[serde(default)]
    pub initial: Map<String, Value>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub expect: Vec<Expect>,
}

#[derive(Debug, Deserialize)]
pub struct Event {
    pub tick: u32,
    pub set: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
pub struct Expect {
    pub tick: u32,
    pub status: Option<Status>,
    pub active: Option<String>,
}

impl Timeline {
    pub fn keys(&self) -> BTreeSet<String> {
        let mut k: BTreeSet<String> = self.initial.keys().cloned().collect();
        for e in &self.events {
            k.extend(e.set.keys().cloned());
        }
        k
    }
}

pub fn load_tree(path: &std::path::Path) -> Result<Tree> {
    let v: Value = crate::common::load_json(path)?;
    Tree::from_json(&v).map_err(|e| match e {
        AiError::Parse { msg, .. } => parse_err(path.display().to_string(), msg),
        e => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(v: Value) -> Tree {
        Tree::from_json(&v).unwrap()
    }

    #[test]
    fn validator_finds_problems() {
        let t = tree(json!({"root": {"type": "selector", "children": [
            {"type": "succeeder", "child": {"type": "action", "name": "idle"}},
            {"type": "condition", "key": "enemy", "name": "late"},
            {"type": "inverter"},
            {"type": "teleport"}
        ]}}));
        let issues = t.validate(&BTreeSet::new());
        let msgs: Vec<_> = issues.iter().map(|i| i.message.as_str()).collect();
        assert!(msgs.iter().any(|m| m.contains("unknown node type")));
        assert!(msgs.iter().any(|m| m.contains("unreachable")));
        assert!(msgs.iter().any(|m| m.contains("exactly 1 child")));
        assert!(msgs.iter().any(|m| m.contains("read but never written")));
    }

    #[test]
    fn simulation_is_deterministic_and_stateful() {
        let t = tree(json!({"root": {"type": "selector", "children": [
            {"type": "sequence", "children": [
                {"type": "condition", "key": "enemy"},
                {"type": "action", "name": "attack", "ticks": 2, "writes": {"enemy": false}}
            ]},
            {"type": "action", "name": "patrol"}
        ]}}));
        let mut bb = Map::new();
        bb.insert("enemy".into(), json!(true));
        let mut s = Sim::new(&t, bb);
        assert_eq!(s.tick(), Status::Running);
        assert_eq!(s.active(), Some("attack"));
        assert_eq!(s.tick(), Status::Success);
        assert_eq!(s.tick(), Status::Success);
        assert_eq!(s.active(), Some("patrol"));
    }

    #[test]
    fn conditions_and_parallel() {
        let mut bb = Map::new();
        bb.insert("hp".into(), json!(30));
        assert!(eval_condition(&bb, "hp", "lt", &json!(50)));
        assert!(!eval_condition(&bb, "hp", "ge", &json!(50)));
        assert!(!eval_condition(&bb, "ammo", "exists", &Value::Null));
        let t = tree(
            json!({"root": {"type": "parallel", "success": 2, "children": [
            {"type": "wait", "ticks": 3}, {"type": "action", "name": "a"}]}}),
        );
        let mut s = Sim::new(&t, Map::new());
        assert_eq!(s.tick(), Status::Running);
        assert_eq!(s.tick(), Status::Running);
        assert_eq!(s.tick(), Status::Success);
    }
}
