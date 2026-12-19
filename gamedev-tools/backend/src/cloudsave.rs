//! Cloud-save sync: vector clocks, three-way JSON merge with per-field policies
//! and a virtual-clock simulation of devices going offline and syncing.

use crate::common::{invalid, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Per-field merge policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldPolicy {
    /// Newest side wins (by `updated_at` inside the value, else save timestamp).
    Latest,
    Ours,
    Theirs,
    Max,
    Min,
    /// Numeric counter: base + (ours - base) + (theirs - base).
    Counter,
    /// Grow-only set union of arrays.
    Union,
    /// Never auto-resolve: reported as an unresolved conflict.
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    #[serde(default = "default_policy")]
    pub default: FieldPolicy,
    /// Dot paths (`stats.best`) to policies; the longest matching prefix wins.
    #[serde(default)]
    pub fields: BTreeMap<String, FieldPolicy>,
}

fn default_policy() -> FieldPolicy {
    FieldPolicy::Latest
}

impl Policy {
    pub fn lookup(&self, path: &str) -> (FieldPolicy, bool) {
        if let Some(p) = self.fields.get(path) {
            return (*p, true);
        }
        let mut cur = path;
        while let Some(i) = cur.rfind('.') {
            cur = &cur[..i];
            if let Some(p) = self.fields.get(cur) {
                return (*p, false);
            }
        }
        (self.default, false)
    }

    /// Policy used by the simulator's save layout.
    pub fn demo() -> Self {
        let fields = [
            ("coins", FieldPolicy::Counter),
            ("best_score", FieldPolicy::Max),
            ("unlocked", FieldPolicy::Union),
            ("settings", FieldPolicy::Latest),
            ("_meta", FieldPolicy::Latest),
        ];
        Policy {
            default: FieldPolicy::Latest,
            fields: fields.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conflict {
    pub path: String,
    pub policy: FieldPolicy,
    pub ours: Value,
    pub theirs: Value,
    pub merged: Value,
    pub resolved: bool,
}

/// Three-way merge of JSON saves. `ts_*` are save-level timestamps for `latest`.
pub fn merge(
    base: &Value,
    ours: &Value,
    theirs: &Value,
    ts_ours: i64,
    ts_theirs: i64,
    policy: &Policy,
) -> (Value, Vec<Conflict>) {
    let mut conflicts = Vec::new();
    let merged = merge_at(
        "",
        Some(base),
        Some(ours),
        Some(theirs),
        (ts_ours, ts_theirs),
        policy,
        &mut conflicts,
    )
    .unwrap_or(Value::Null);
    (merged, conflicts)
}

fn ts_of(v: Option<&Value>, fallback: i64) -> i64 {
    v.and_then(|v| v.get("updated_at"))
        .and_then(Value::as_i64)
        .unwrap_or(fallback)
}

fn merge_at(
    path: &str,
    b: Option<&Value>,
    o: Option<&Value>,
    t: Option<&Value>,
    ts: (i64, i64),
    pol: &Policy,
    out: &mut Vec<Conflict>,
) -> Option<Value> {
    if o == b {
        return t.cloned();
    }
    if t == b {
        return o.cloned();
    }
    let (policy, exact) = pol.lookup(path);
    // Equal edits on both sides agree — except counters, where both deltas count.
    if o == t && (policy != FieldPolicy::Counter || o.is_some_and(Value::is_object)) {
        return o.cloned();
    }
    let whole = exact
        && matches!(
            policy,
            FieldPolicy::Latest | FieldPolicy::Ours | FieldPolicy::Theirs | FieldPolicy::Manual
        );
    if let (Some(Value::Object(om)), Some(Value::Object(tm)), false) = (o, t, whole) {
        let bm = b.and_then(Value::as_object);
        let keys: BTreeSet<&String> = om.keys().chain(tm.keys()).collect();
        let mut m = Map::new();
        for k in keys {
            let child = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            if let Some(v) = merge_at(
                &child,
                bm.and_then(|m| m.get(k)),
                om.get(k),
                tm.get(k),
                ts,
                pol,
                out,
            ) {
                m.insert(k.clone(), v);
            }
        }
        return Some(Value::Object(m));
    }
    let (merged, resolved) = resolve(policy, b, o, t, ts);
    out.push(Conflict {
        path: path.to_string(),
        policy,
        ours: o.cloned().unwrap_or(Value::Null),
        theirs: t.cloned().unwrap_or(Value::Null),
        merged: merged.clone().unwrap_or(Value::Null),
        resolved,
    });
    merged
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

fn number(x: f64, ints: bool) -> Value {
    if ints {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn resolve(
    policy: FieldPolicy,
    b: Option<&Value>,
    o: Option<&Value>,
    t: Option<&Value>,
    ts: (i64, i64),
) -> (Option<Value>, bool) {
    let latest = || {
        if ts_of(t, ts.1) > ts_of(o, ts.0) {
            t.cloned()
        } else {
            o.cloned()
        }
    };
    let ints = [o, t].iter().all(|v| v.is_none_or(|v| v.is_i64()));
    match policy {
        FieldPolicy::Latest => (latest(), true),
        FieldPolicy::Ours => (o.cloned(), true),
        FieldPolicy::Theirs => (t.cloned(), true),
        FieldPolicy::Manual => (o.cloned(), false),
        FieldPolicy::Max | FieldPolicy::Min => match (num(o), num(t)) {
            (Some(x), Some(y)) => {
                let v = if policy == FieldPolicy::Max {
                    x.max(y)
                } else {
                    x.min(y)
                };
                (Some(number(v, ints)), true)
            }
            (Some(_), None) if t.is_none() => (o.cloned(), true),
            (None, Some(_)) if o.is_none() => (t.cloned(), true),
            _ => (o.cloned(), false),
        },
        FieldPolicy::Counter => {
            let base = num(b).unwrap_or(0.0);
            match (
                num(o).or(o.is_none().then_some(base)),
                num(t).or(t.is_none().then_some(base)),
            ) {
                (Some(x), Some(y)) => (
                    Some(number(
                        base + (x - base) + (y - base),
                        ints && b.is_none_or(|v| v.is_i64()),
                    )),
                    true,
                ),
                _ => (o.cloned(), false),
            }
        }
        FieldPolicy::Union => match (o.map(Value::as_array), t.map(Value::as_array)) {
            (Some(Some(x)), Some(Some(y))) => {
                let mut v = x.clone();
                for e in y {
                    if !v.contains(e) {
                        v.push(e.clone());
                    }
                }
                (Some(Value::Array(v)), true)
            }
            (Some(Some(_)), None) => (o.cloned(), true),
            (None, Some(Some(_))) => (t.cloned(), true),
            _ => (o.cloned(), false),
        },
    }
}

/// Causality relation between two vector clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Causality {
    Equal,
    Before,
    After,
    Concurrent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VClock(pub BTreeMap<String, u64>);

impl VClock {
    pub fn tick(&mut self, node: &str) {
        *self.0.entry(node.to_string()).or_default() += 1;
    }
    pub fn join(&mut self, other: &VClock) {
        for (k, v) in &other.0 {
            let e = self.0.entry(k.clone()).or_default();
            *e = (*e).max(*v);
        }
    }
    /// How `self` relates to `other`.
    pub fn compare(&self, other: &VClock) -> Causality {
        let (mut less, mut greater) = (false, false);
        for k in self.0.keys().chain(other.0.keys()) {
            let (a, b) = (
                self.0.get(k).copied().unwrap_or(0),
                other.0.get(k).copied().unwrap_or(0),
            );
            less |= a < b;
            greater |= a > b;
        }
        match (less, greater) {
            (false, false) => Causality::Equal,
            (true, false) => Causality::Before,
            (false, true) => Causality::After,
            (true, true) => Causality::Concurrent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    /// Whole-save last-write-wins by timestamp.
    Lww,
    /// Vector clocks + three-way merge with field policies.
    Merge,
}

#[derive(Debug, Clone)]
pub struct SimParams {
    pub devices: usize,
    pub steps: usize,
    pub offline_rate: f64,
    pub sync_rate: f64,
    pub strategy: Strategy,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimReport {
    pub strategy: Strategy,
    pub syncs: usize,
    pub uploads: usize,
    pub downloads: usize,
    pub concurrent: usize,
    pub field_conflicts: usize,
    pub unresolved: usize,
    pub converged: bool,
    pub expected: Value,
    pub actual: Value,
    pub lost: Vec<String>,
}

impl SimReport {
    pub fn ok(&self) -> bool {
        self.converged && self.lost.is_empty() && self.unresolved == 0
    }
}

struct Device {
    name: String,
    save: Value,
    clock: VClock,
    base: Value,
    online: bool,
}

fn empty_save() -> Value {
    json!({"coins": 0, "best_score": 0, "unlocked": [], "settings": {"volume": 5, "updated_at": 0}, "_meta": {"updated_at": 0}})
}

fn save_ts(v: &Value) -> i64 {
    v.pointer("/_meta/updated_at")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// Run the multi-device simulation on a virtual clock (one tick per step).
pub fn simulate(p: &SimParams, seed: u64) -> Result<SimReport> {
    if p.devices == 0 {
        return Err(invalid("need at least one device"));
    }
    let policy = Policy::demo();
    let mut rng = Rng::new(seed);
    let mut server = (empty_save(), VClock::default());
    let mut devs: Vec<Device> = (0..p.devices)
        .map(|i| Device {
            name: format!("dev{i}"),
            save: empty_save(),
            clock: VClock::default(),
            base: empty_save(),
            online: true,
        })
        .collect();
    let (mut coins, mut best, mut unlocks, mut settings) = (
        0i64,
        0i64,
        BTreeSet::new(),
        json!({"volume": 5, "updated_at": 0}),
    );
    let mut r = SimReport {
        strategy: p.strategy,
        syncs: 0,
        uploads: 0,
        downloads: 0,
        concurrent: 0,
        field_conflicts: 0,
        unresolved: 0,
        converged: false,
        expected: Value::Null,
        actual: Value::Null,
        lost: vec![],
    };
    let mut unlock_id = 0;
    for now in 1..=p.steps as i64 {
        let d = &mut devs[rng.below(p.devices as u64) as usize];
        if rng.chance(p.offline_rate) {
            d.online = !d.online;
        }
        // Local play session.
        let earned = rng.range(1, 30);
        let mut c = d.save["coins"].as_i64().unwrap_or(0) + earned;
        coins += earned;
        if c >= 20 && rng.chance(0.3) {
            let spent = rng.range(5, 20);
            c -= spent;
            coins -= spent;
        }
        d.save["coins"] = json!(c);
        let score = rng.range(0, 10_000);
        best = best.max(score);
        let b = d.save["best_score"].as_i64().unwrap_or(0).max(score);
        d.save["best_score"] = json!(b);
        if rng.chance(0.2) {
            unlock_id += 1;
            let u = format!("item{unlock_id}");
            unlocks.insert(u.clone());
            d.save["unlocked"]
                .as_array_mut()
                .expect("array")
                .push(json!(u));
        }
        if rng.chance(0.05) {
            settings = json!({"volume": rng.range(0, 10), "updated_at": now});
            d.save["settings"] = settings.clone();
        }
        d.save["_meta"] = json!({"updated_at": now, "device": d.name});
        d.clock.tick(&d.name);
        if d.online && rng.chance(p.sync_rate) {
            sync(d, &mut server, &policy, p.strategy, &mut r);
        }
    }
    // Everyone comes back online; two full rounds must converge.
    for _ in 0..2 {
        for d in devs.iter_mut() {
            d.online = true;
            sync(d, &mut server, &policy, p.strategy, &mut r);
        }
    }
    r.converged = devs.iter().all(|d| d.save == server.0);
    let s = &server.0;
    let got_unlocks: BTreeSet<String> = s["unlocked"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if s["coins"].as_i64() != Some(coins) {
        r.lost.push(format!(
            "coins: expected {coins}, server has {}",
            s["coins"]
        ));
    }
    if s["best_score"].as_i64() != Some(best) {
        r.lost.push(format!(
            "best_score: expected {best}, server has {}",
            s["best_score"]
        ));
    }
    let missing = unlocks.difference(&got_unlocks).count();
    if missing > 0 {
        r.lost.push(format!(
            "unlocked: {missing} of {} unlocks lost",
            unlocks.len()
        ));
    }
    if s["settings"] != settings {
        r.lost.push(format!(
            "settings: expected {settings}, server has {}",
            s["settings"]
        ));
    }
    r.expected = json!({"coins": coins, "best_score": best, "unlocked": unlocks.len(), "settings": settings});
    r.actual = json!({"coins": s["coins"], "best_score": s["best_score"], "unlocked": got_unlocks.len(), "settings": s["settings"]});
    Ok(r)
}

fn sync(
    d: &mut Device,
    server: &mut (Value, VClock),
    policy: &Policy,
    strategy: Strategy,
    r: &mut SimReport,
) {
    r.syncs += 1;
    match d.clock.compare(&server.1) {
        Causality::Equal => {}
        Causality::After => {
            r.uploads += 1;
            *server = (d.save.clone(), d.clock.clone());
        }
        Causality::Before => {
            r.downloads += 1;
            d.save = server.0.clone();
            d.clock = server.1.clone();
        }
        Causality::Concurrent => {
            r.concurrent += 1;
            let merged = match strategy {
                Strategy::Lww => {
                    if save_ts(&d.save) > save_ts(&server.0) {
                        d.save.clone()
                    } else {
                        server.0.clone()
                    }
                }
                Strategy::Merge => {
                    let (m, conflicts) = merge(
                        &d.base,
                        &server.0,
                        &d.save,
                        save_ts(&server.0),
                        save_ts(&d.save),
                        policy,
                    );
                    r.field_conflicts += conflicts.len();
                    r.unresolved += conflicts.iter().filter(|c| !c.resolved).count();
                    m
                }
            };
            let mut clock = d.clock.clone();
            clock.join(&server.1);
            clock.tick("server");
            *server = (merged, clock);
            d.save = server.0.clone();
            d.clock = server.1.clone();
        }
    }
    d.base = d.save.clone();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_policies() {
        let base = json!({"coins": 10, "best": 5, "tags": ["a"], "name": "x", "opts": {"vol": 1, "updated_at": 1}});
        let ours = json!({"coins": 15, "best": 9, "tags": ["a", "b"], "name": "y", "opts": {"vol": 2, "updated_at": 3}});
        let theirs = json!({"coins": 12, "best": 7, "tags": ["a", "c"], "name": "z", "opts": {"vol": 3, "updated_at": 5}});
        let mut pol = Policy {
            default: FieldPolicy::Latest,
            fields: BTreeMap::new(),
        };
        pol.fields.insert("coins".into(), FieldPolicy::Counter);
        pol.fields.insert("best".into(), FieldPolicy::Max);
        pol.fields.insert("tags".into(), FieldPolicy::Union);
        pol.fields.insert("name".into(), FieldPolicy::Manual);
        pol.fields.insert("opts".into(), FieldPolicy::Latest);
        let (m, c) = merge(&base, &ours, &theirs, 100, 50, &pol);
        assert_eq!(m["coins"], json!(17));
        assert_eq!(m["best"], json!(9));
        assert_eq!(m["tags"], json!(["a", "b", "c"]));
        assert_eq!(m["opts"]["vol"], json!(3), "theirs has newer updated_at");
        assert_eq!(c.iter().filter(|c| !c.resolved).count(), 1);
    }

    #[test]
    fn vector_clock_order() {
        let mut a = VClock::default();
        a.tick("a");
        let mut b = a.clone();
        b.tick("b");
        assert_eq!(a.compare(&b), Causality::Before);
        a.tick("a");
        assert_eq!(a.compare(&b), Causality::Concurrent);
        b.join(&a);
        assert_eq!(b.compare(&a), Causality::After);
    }

    #[test]
    fn merge_strategy_loses_nothing_lww_does() {
        let mut p = SimParams {
            devices: 4,
            steps: 600,
            offline_rate: 0.15,
            sync_rate: 0.5,
            strategy: Strategy::Merge,
        };
        let ok = simulate(&p, 9).unwrap();
        assert!(ok.ok(), "{:?}", ok.lost);
        assert!(ok.concurrent > 0);
        p.strategy = Strategy::Lww;
        let bad = simulate(&p, 9).unwrap();
        assert!(!bad.lost.is_empty());
    }
}
