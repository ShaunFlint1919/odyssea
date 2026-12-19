//! Transactional inventory engine: replays an op log of grant / consume / trade /
//! craft operations atomically, enforces idempotency keys, classifies rejected
//! debits as double-spend attempts and checks conservation invariants.

use crate::common::{fnv1a, invalid, FastMap, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub type Items = BTreeMap<String, i64>;

/// One operation of the log. Every op carries an idempotency `key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Op {
    Grant {
        key: String,
        player: String,
        items: Items,
    },
    Consume {
        key: String,
        player: String,
        items: Items,
    },
    /// `from` gives `give` to `to` and receives `take` from `to`, atomically.
    Trade {
        key: String,
        from: String,
        to: String,
        #[serde(default)]
        give: Items,
        #[serde(default)]
        take: Items,
    },
    Craft {
        key: String,
        player: String,
        recipe: String,
        #[serde(default = "one")]
        times: i64,
    },
}

fn one() -> i64 {
    1
}

impl Op {
    pub fn key(&self) -> &str {
        match self {
            Op::Grant { key, .. }
            | Op::Consume { key, .. }
            | Op::Trade { key, .. }
            | Op::Craft { key, .. } => key,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Op::Grant { .. } => "grant",
            Op::Consume { .. } => "consume",
            Op::Trade { .. } => "trade",
            Op::Craft { .. } => "craft",
        }
    }
    /// Same value as [`Op::fingerprint`], streamed without allocating.
    pub fn fingerprint_fast(&self) -> u64 {
        struct Fnv(u64);
        impl Fnv {
            #[inline]
            fn bytes(&mut self, b: &[u8]) {
                for &x in b {
                    self.byte(x);
                }
            }
            #[inline]
            fn byte(&mut self, x: u8) {
                self.0 = (self.0 ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3);
            }
            fn items(&mut self, m: &Items) {
                for (k, v) in m {
                    self.bytes(k.as_bytes());
                    self.byte(0xff);
                    self.bytes(&v.to_le_bytes());
                }
                self.byte(0xfe);
            }
        }
        let mut h = Fnv(0xcbf2_9ce4_8422_2325);
        h.bytes(self.kind().as_bytes());
        h.byte(0);
        match self {
            Op::Grant { player, items, .. } | Op::Consume { player, items, .. } => {
                h.bytes(player.as_bytes());
                h.byte(0);
                h.items(items);
            }
            Op::Trade {
                from,
                to,
                give,
                take,
                ..
            } => {
                h.bytes(from.as_bytes());
                h.byte(0);
                h.bytes(to.as_bytes());
                h.byte(0);
                h.items(give);
                h.items(take);
            }
            Op::Craft {
                player,
                recipe,
                times,
                ..
            } => {
                h.bytes(player.as_bytes());
                h.byte(0);
                h.bytes(recipe.as_bytes());
                h.bytes(&times.to_le_bytes());
            }
        }
        h.0
    }

    /// Stable payload fingerprint (reference implementation: buffers then hashes).
    pub fn fingerprint(&self) -> u64 {
        fn items(h: &mut Vec<u8>, m: &Items) {
            for (k, v) in m {
                h.extend_from_slice(k.as_bytes());
                h.push(0xff);
                h.extend_from_slice(&v.to_le_bytes());
            }
            h.push(0xfe);
        }
        let mut b = Vec::with_capacity(96);
        b.extend_from_slice(self.kind().as_bytes());
        b.push(0);
        match self {
            Op::Grant {
                player, items: m, ..
            }
            | Op::Consume {
                player, items: m, ..
            } => {
                b.extend_from_slice(player.as_bytes());
                b.push(0);
                items(&mut b, m);
            }
            Op::Trade {
                from,
                to,
                give,
                take,
                ..
            } => {
                b.extend_from_slice(from.as_bytes());
                b.push(0);
                b.extend_from_slice(to.as_bytes());
                b.push(0);
                items(&mut b, give);
                items(&mut b, take);
            }
            Op::Craft {
                player,
                recipe,
                times,
                ..
            } => {
                b.extend_from_slice(player.as_bytes());
                b.push(0);
                b.extend_from_slice(recipe.as_bytes());
                b.extend_from_slice(&times.to_le_bytes());
            }
        }
        fnv1a(&b)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Recipe {
    pub inputs: Items,
    pub outputs: Items,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_stack")]
    pub max_stack: i64,
    #[serde(default)]
    pub stack_limits: BTreeMap<String, i64>,
    #[serde(default)]
    pub recipes: BTreeMap<String, Recipe>,
    /// Ops to look back when classifying an insufficient debit as a double spend.
    #[serde(default = "default_window")]
    pub double_spend_window: usize,
}

fn default_stack() -> i64 {
    1_000_000_000
}
fn default_window() -> usize {
    64
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_stack: default_stack(),
            stack_limits: BTreeMap::new(),
            recipes: BTreeMap::new(),
            double_spend_window: default_window(),
        }
    }
}

impl Config {
    pub fn limit(&self, item: &str) -> i64 {
        self.stack_limits
            .get(item)
            .copied()
            .unwrap_or(self.max_stack)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Incident {
    pub index: usize,
    pub key: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    pub ops: usize,
    pub applied: BTreeMap<String, usize>,
    pub replayed: usize,
    pub key_conflicts: usize,
    pub double_spends: usize,
    pub rejected: usize,
    pub violations: usize,
    pub incidents: Vec<Incident>,
    pub players: usize,
    pub minted: BTreeMap<String, i64>,
    pub burned: BTreeMap<String, i64>,
    pub totals: BTreeMap<String, i64>,
    /// FNV digest of the final (player, item, qty) state, for diffing runs.
    pub state_digest: String,
}

impl Report {
    pub fn ok(&self, strict: bool) -> bool {
        self.key_conflicts == 0
            && self.double_spends == 0
            && self.violations == 0
            && (!strict || self.rejected == 0)
    }
}

/// Final state: player -> item -> qty (only non-zero stacks).
pub type State = BTreeMap<String, BTreeMap<String, i64>>;

/// Digest over a sorted state.
pub fn digest(state: &State) -> String {
    let mut b = Vec::new();
    for (p, inv) in state {
        for (i, q) in inv {
            if *q != 0 {
                b.extend_from_slice(p.as_bytes());
                b.push(0);
                b.extend_from_slice(i.as_bytes());
                b.push(0);
                b.extend_from_slice(&q.to_le_bytes());
            }
        }
    }
    format!("{:016x}", fnv1a(&b))
}

pub(crate) const MAX_INCIDENTS: usize = 200;

pub(crate) fn push_incident(r: &mut Report, index: usize, key: &str, kind: &str, detail: String) {
    if r.incidents.len() < MAX_INCIDENTS {
        r.incidents.push(Incident {
            index,
            key: key.to_string(),
            kind: kind.to_string(),
            detail,
        });
    }
}

/// Validate quantities of an op (all strictly positive, recipe known).
pub(crate) fn validate_op(op: &Op, cfg: &Config) -> std::result::Result<(), String> {
    let pos = |m: &Items| {
        m.iter()
            .find(|(_, q)| **q <= 0)
            .map(|(i, q)| format!("non-positive quantity {q} for {i}"))
    };
    let err = match op {
        Op::Grant { items, .. } | Op::Consume { items, .. } => pos(items),
        Op::Trade {
            from,
            to,
            give,
            take,
            ..
        } => {
            if from == to {
                Some("self-trade".to_string())
            } else if give.is_empty() && take.is_empty() {
                Some("empty trade".to_string())
            } else {
                pos(give).or_else(|| pos(take))
            }
        }
        Op::Craft { recipe, times, .. } => {
            if *times <= 0 {
                Some(format!("non-positive craft count {times}"))
            } else if !cfg.recipes.contains_key(recipe) {
                Some(format!("unknown recipe {recipe}"))
            } else {
                None
            }
        }
    };
    err.map_or(Ok(()), Err)
}

/// Reference (unoptimised) engine: string-keyed nested maps. Kept as the
/// correctness oracle for the optimised [`replay`] and for benchmarks.
pub fn replay_reference(ops: &[Op], cfg: &Config) -> (Report, State) {
    let mut inv: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut seen: HashMap<String, u64> = HashMap::new();
    // (player,item) -> (op index, balance before the debit)
    let mut last_debit: HashMap<(String, String), (usize, i64)> = HashMap::new();
    let mut r = Report {
        ops: ops.len(),
        ..Default::default()
    };

    for (idx, op) in ops.iter().enumerate() {
        let fp = op.fingerprint();
        if let Some(&prev) = seen.get(op.key()) {
            if prev == fp {
                r.replayed += 1;
            } else {
                r.key_conflicts += 1;
                push_incident(
                    &mut r,
                    idx,
                    op.key(),
                    "key_conflict",
                    "idempotency key reused with a different payload".into(),
                );
            }
            continue;
        }
        seen.insert(op.key().to_string(), fp);
        if let Err(e) = validate_op(op, cfg) {
            r.rejected += 1;
            push_incident(&mut r, idx, op.key(), "invalid", e);
            continue;
        }
        // Build the list of deltas (player, item, delta).
        let mut deltas: Vec<(String, String, i64)> = Vec::new();
        match op {
            Op::Grant { player, items, .. } => {
                deltas.extend(items.iter().map(|(i, q)| (player.clone(), i.clone(), *q)))
            }
            Op::Consume { player, items, .. } => {
                deltas.extend(items.iter().map(|(i, q)| (player.clone(), i.clone(), -*q)))
            }
            Op::Trade {
                from,
                to,
                give,
                take,
                ..
            } => {
                for (i, q) in give {
                    deltas.push((from.clone(), i.clone(), -*q));
                    deltas.push((to.clone(), i.clone(), *q));
                }
                for (i, q) in take {
                    deltas.push((to.clone(), i.clone(), -*q));
                    deltas.push((from.clone(), i.clone(), *q));
                }
            }
            Op::Craft {
                player,
                recipe,
                times,
                ..
            } => {
                let rc = &cfg.recipes[recipe];
                for (i, q) in &rc.inputs {
                    deltas.push((player.clone(), i.clone(), -*q * times));
                }
                for (i, q) in &rc.outputs {
                    deltas.push((player.clone(), i.clone(), *q * times));
                }
            }
        }
        // Net per (player,item) then check.
        let mut net: BTreeMap<(String, String), i64> = BTreeMap::new();
        for (p, i, d) in &deltas {
            *net.entry((p.clone(), i.clone())).or_default() += d;
        }
        let mut failure: Option<(String, String)> = None;
        for ((p, i), d) in &net {
            let have = inv.get(p).and_then(|m| m.get(i)).copied().unwrap_or(0);
            let after = have + d;
            if after < 0 {
                let ds = last_debit
                    .get(&(p.clone(), i.clone()))
                    .filter(|(at, before)| idx - at <= cfg.double_spend_window && *before >= -d);
                let detail = format!("{p} needs {} {i}, has {have}", -d);
                failure = Some(if let Some((at, _)) = ds {
                    (
                        "double_spend".into(),
                        format!("{detail}; funds already spent by op #{at}"),
                    )
                } else {
                    ("insufficient".into(), detail)
                });
                break;
            }
            if after > cfg.limit(i) {
                failure = Some((
                    "stack_overflow".into(),
                    format!("{p} would hold {after} {i} (limit {})", cfg.limit(i)),
                ));
                break;
            }
        }
        if let Some((kind, detail)) = failure {
            if kind == "double_spend" {
                r.double_spends += 1;
            } else {
                r.rejected += 1;
            }
            push_incident(&mut r, idx, op.key(), &kind, detail);
            continue;
        }
        for ((p, i), d) in net {
            let slot = inv
                .entry(p.clone())
                .or_default()
                .entry(i.clone())
                .or_default();
            if d < 0 {
                last_debit.insert((p, i), (idx, *slot));
            }
            *slot += d;
        }
        account(&mut r, op, cfg);
        *r.applied.entry(op.kind().to_string()).or_default() += 1;
    }
    let state: State = inv
        .into_iter()
        .map(|(p, m)| {
            (
                p,
                m.into_iter()
                    .filter(|(_, q)| *q != 0)
                    .collect::<BTreeMap<_, _>>(),
            )
        })
        .filter(|(_, m)| !m.is_empty())
        .collect();
    finish(&mut r, &state);
    (r, state)
}

/// Record minted / burned amounts for an applied op (trades mint and burn nothing).
pub(crate) fn account(r: &mut Report, op: &Op, cfg: &Config) {
    match op {
        Op::Grant { items, .. } => {
            for (i, q) in items {
                *r.minted.entry(i.clone()).or_default() += q;
            }
        }
        Op::Consume { items, .. } => {
            for (i, q) in items {
                *r.burned.entry(i.clone()).or_default() += q;
            }
        }
        Op::Trade { .. } => {}
        Op::Craft { recipe, times, .. } => {
            let rc = &cfg.recipes[recipe];
            for (i, q) in &rc.inputs {
                *r.burned.entry(i.clone()).or_default() += q * times;
            }
            for (i, q) in &rc.outputs {
                *r.minted.entry(i.clone()).or_default() += q * times;
            }
        }
    }
}

/// Conservation + non-negativity checks over the final state.
pub(crate) fn finish(r: &mut Report, state: &State) {
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for inv in state.values() {
        for (i, q) in inv {
            *totals.entry(i.clone()).or_default() += q;
            if *q < 0 {
                r.violations += 1;
            }
        }
    }
    let mut items: Vec<&String> = r
        .minted
        .keys()
        .chain(r.burned.keys())
        .chain(totals.keys())
        .collect();
    items.sort();
    items.dedup();
    let mut bad = Vec::new();
    for i in items {
        let expect = r.minted.get(i).copied().unwrap_or(0) - r.burned.get(i).copied().unwrap_or(0);
        let got = totals.get(i).copied().unwrap_or(0);
        if expect != got {
            bad.push(format!(
                "{i}: minted-burned={expect} but players hold {got}"
            ));
        }
    }
    for b in bad {
        r.violations += 1;
        push_incident(r, usize::MAX, "-", "conservation", b);
    }
    r.players = state.len();
    r.totals = totals;
    r.state_digest = digest(state);
}

/// Compare a replayed state against an externally supplied snapshot (e.g. a DB dump).
pub fn diff_snapshot(state: &State, snapshot: &State) -> Vec<String> {
    let mut out = Vec::new();
    let empty = BTreeMap::new();
    let mut players: Vec<&String> = state.keys().chain(snapshot.keys()).collect();
    players.sort();
    players.dedup();
    for p in players {
        let a = state.get(p).unwrap_or(&empty);
        let b = snapshot.get(p).unwrap_or(&empty);
        let mut items: Vec<&String> = a.keys().chain(b.keys()).collect();
        items.sort();
        items.dedup();
        for i in items {
            let (x, y) = (
                a.get(i).copied().unwrap_or(0),
                b.get(i).copied().unwrap_or(0),
            );
            if y < 0 {
                out.push(format!("snapshot has negative stack {p}/{i} = {y}"));
            } else if x != y {
                out.push(format!("{p}/{i}: replay={x} snapshot={y}"));
            }
        }
    }
    out
}

/// Generation knobs for a synthetic op log.
#[derive(Debug, Clone)]
pub struct GenParams {
    pub players: usize,
    pub ops: usize,
    pub duplicate_rate: f64,
    pub conflict_rate: f64,
    pub overspend_rate: f64,
}

/// Recipes used by the generator (also printed into generated configs).
pub fn demo_config() -> Config {
    let mut recipes = BTreeMap::new();
    let r = |ins: &[(&str, i64)], outs: &[(&str, i64)]| Recipe {
        inputs: ins.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        outputs: outs.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
    };
    recipes.insert(
        "iron_sword".into(),
        r(&[("iron", 3), ("wood", 1)], &[("iron_sword", 1)]),
    );
    recipes.insert(
        "potion".into(),
        r(&[("herb", 2), ("water", 1)], &[("potion", 1)]),
    );
    recipes.insert("plank".into(), r(&[("wood", 2)], &[("plank", 3)]));
    Config {
        recipes,
        ..Config::default()
    }
}

const GEN_ITEMS: [&str; 6] = ["gold", "iron", "wood", "herb", "water", "gem"];

/// Generate a plausible op log. The generator tracks balances so that ordinary
/// ops are valid; `overspend_rate` injects debits beyond the balance (double
/// spends / insufficient funds), `duplicate_rate` re-sends earlier ops (client
/// retries) and `conflict_rate` reuses a key for a different payload.
pub fn generate(p: &GenParams, seed: u64) -> Result<Vec<Op>> {
    if p.players < 2 {
        return Err(invalid("need at least 2 players"));
    }
    let mut rng = Rng::new(seed);
    let cfg = demo_config();
    let recipes: Vec<(&String, &Recipe)> = cfg.recipes.iter().collect();
    let mut bal: HashMap<(usize, &str), i64> = HashMap::new();
    let mut ops: Vec<Op> = Vec::with_capacity(p.ops);
    let name = |i: usize| format!("p{i:05}");
    let mut n = 0usize;
    // Pick an item the player holds, if any.
    let held = |bal: &HashMap<(usize, &str), i64>,
                pl: usize,
                rng: &mut Rng|
     -> Option<(&'static str, i64)> {
        let start = rng.below(GEN_ITEMS.len() as u64) as usize;
        (0..GEN_ITEMS.len())
            .map(|k| GEN_ITEMS[(start + k) % GEN_ITEMS.len()])
            .find_map(|i| bal.get(&(pl, i)).filter(|q| **q > 0).map(|q| (i, *q)))
    };
    while ops.len() < p.ops {
        if !ops.is_empty() && rng.chance(p.duplicate_rate) {
            let j = ops.len() - 1 - rng.below(ops.len().min(50) as u64) as usize;
            ops.push(ops[j].clone());
            continue;
        }
        n += 1;
        // Double submit: the client re-sends its last debit under a fresh key.
        if rng.chance(p.overspend_rate / 2.0) {
            if let Some(prev) = ops
                .iter()
                .rev()
                .take(4)
                .find(|o| matches!(o, Op::Consume { .. } | Op::Trade { .. }))
            {
                let mut dup = prev.clone();
                match &mut dup {
                    Op::Consume { key, .. } | Op::Trade { key, .. } => *key = format!("op-{n:07}"),
                    _ => {}
                }
                ops.push(dup);
                continue;
            }
        }
        let conflict = !ops.is_empty() && rng.chance(p.conflict_rate);
        let key = if conflict {
            ops[rng.below(ops.len() as u64) as usize].key().to_string()
        } else {
            format!("op-{n:07}")
        };
        let pl = rng.below(p.players as u64) as usize;
        let roll = rng.below(100);
        let over = rng.chance(p.overspend_rate);
        let mut deltas: Vec<(usize, &str, i64)> = vec![];
        let op = match (roll, held(&bal, pl, &mut rng)) {
            (45..=69, Some((item, have))) => {
                let q = if over {
                    have + rng.range(1, 40)
                } else {
                    rng.range(1, have)
                };
                deltas.push((pl, item, -q));
                Op::Consume {
                    key,
                    player: name(pl),
                    items: [(item.to_string(), q)].into_iter().collect(),
                }
            }
            (70..=84, Some((item, have))) => {
                let to = (pl + 1 + rng.below(p.players as u64 - 1) as usize) % p.players;
                let q = if over {
                    have + rng.range(1, 40)
                } else {
                    rng.range(1, have)
                };
                deltas.push((pl, item, -q));
                deltas.push((to, item, q));
                let mut take = Items::new();
                if let Some((ti, th)) = held(&bal, to, &mut rng).filter(|_| rng.chance(0.5)) {
                    let tq = rng.range(1, th);
                    take.insert(ti.to_string(), tq);
                    deltas.push((to, ti, -tq));
                    deltas.push((pl, ti, tq));
                }
                Op::Trade {
                    key,
                    from: name(pl),
                    to: name(to),
                    give: [(item.to_string(), q)].into_iter().collect(),
                    take,
                }
            }
            (85.., _)
                if recipes.iter().any(|(_, r)| {
                    r.inputs
                        .iter()
                        .all(|(i, q)| bal.get(&(pl, i.as_str())).copied().unwrap_or(0) >= *q)
                }) =>
            {
                let (rname, r) = recipes
                    .iter()
                    .find(|(_, r)| {
                        r.inputs
                            .iter()
                            .all(|(i, q)| bal.get(&(pl, i.as_str())).copied().unwrap_or(0) >= *q)
                    })
                    .expect("checked");
                for (i, q) in &r.inputs {
                    let item = GEN_ITEMS
                        .iter()
                        .find(|g| **g == i.as_str())
                        .copied()
                        .unwrap_or("gold");
                    deltas.push((pl, item, -q));
                }
                Op::Craft {
                    key,
                    player: name(pl),
                    recipe: rname.to_string(),
                    times: 1,
                }
            }
            _ => {
                let items: Items = (0..rng.range(1, 3))
                    .map(|_| {
                        (
                            GEN_ITEMS[rng.below(GEN_ITEMS.len() as u64) as usize].to_string(),
                            rng.range(5, 40),
                        )
                    })
                    .collect();
                for (i, q) in &items {
                    let item = GEN_ITEMS
                        .iter()
                        .find(|g| **g == i.as_str())
                        .copied()
                        .unwrap_or("gold");
                    deltas.push((pl, item, *q));
                }
                Op::Grant {
                    key,
                    player: name(pl),
                    items,
                }
            }
        };
        // Track balances only for ops the engine will apply.
        let valid = !conflict
            && deltas
                .iter()
                .all(|(who, i, d)| bal.get(&(*who, *i)).copied().unwrap_or(0) + d >= 0);
        if valid {
            for (who, i, d) in deltas {
                *bal.entry((who, i)).or_default() += d;
            }
        }
        ops.push(op);
    }
    Ok(ops)
}

/// String interner handing out dense `u32` ids for names borrowed from the input.
#[derive(Default)]
struct Interner<'a> {
    map: FastMap<&'a str, u32>,
    names: Vec<&'a str>,
}

impl<'a> Interner<'a> {
    #[inline]
    fn id(&mut self, s: &'a str) -> u32 {
        if let Some(&i) = self.map.get(s) {
            return i;
        }
        let i = self.names.len() as u32;
        self.map.insert(s, i);
        self.names.push(s);
        i
    }
}

/// One stack: quantity plus the last debit (op index + 1, balance before it)
/// used to classify a later insufficient debit as a double spend.
#[derive(Clone, Copy, Default)]
struct Slot {
    qty: i64,
    debit_at: u32,
    before: i64,
}

/// Optimised replay: interned player/item ids, dense per-player stacks,
/// borrowed idempotency keys, allocation-free fingerprints and a reused delta
/// buffer. Produces exactly the same [`Report`] and [`State`] as
/// [`replay_reference`].
pub fn replay(ops: &[Op], cfg: &Config) -> (Report, State) {
    let mut players = Interner::default();
    let mut items = Interner::default();
    let mut limits: Vec<i64> = Vec::new();
    let mut inv: Vec<Vec<Slot>> = Vec::new();
    let mut seen: FastMap<&str, u64> = FastMap::default();
    seen.reserve(ops.len());
    let mut minted: Vec<i64> = Vec::new();
    let mut burned: Vec<i64> = Vec::new();
    let mut applied = [0usize; 4];
    let mut r = Report {
        ops: ops.len(),
        ..Default::default()
    };
    let mut deltas: Vec<(u32, u32, i64)> = Vec::with_capacity(16);
    let mut net: Vec<(u32, u32, i64)> = Vec::with_capacity(16);

    macro_rules! item {
        ($name:expr) => {{
            let i = items.id($name);
            if i as usize == limits.len() {
                limits.push(cfg.limit($name));
                minted.push(0);
                burned.push(0);
            }
            i
        }};
    }
    macro_rules! player {
        ($name:expr) => {{
            let p = players.id($name);
            if p as usize == inv.len() {
                inv.push(Vec::new());
            }
            p
        }};
    }

    for (idx, op) in ops.iter().enumerate() {
        let fp = op.fingerprint_fast();
        match seen.entry(op.key()) {
            std::collections::hash_map::Entry::Occupied(e) => {
                if *e.get() == fp {
                    r.replayed += 1;
                } else {
                    r.key_conflicts += 1;
                    push_incident(
                        &mut r,
                        idx,
                        op.key(),
                        "key_conflict",
                        "idempotency key reused with a different payload".into(),
                    );
                }
                continue;
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(fp);
            }
        }
        if let Err(e) = validate_op(op, cfg) {
            r.rejected += 1;
            push_incident(&mut r, idx, op.key(), "invalid", e);
            continue;
        }
        deltas.clear();
        let kind = match op {
            Op::Grant {
                player, items: m, ..
            } => {
                let p = player!(player);
                for (i, q) in m {
                    deltas.push((p, item!(i), *q));
                }
                0
            }
            Op::Consume {
                player, items: m, ..
            } => {
                let p = player!(player);
                for (i, q) in m {
                    deltas.push((p, item!(i), -*q));
                }
                1
            }
            Op::Trade {
                from,
                to,
                give,
                take,
                ..
            } => {
                let (f, t) = (player!(from), player!(to));
                for (i, q) in give {
                    let i = item!(i);
                    deltas.push((f, i, -*q));
                    deltas.push((t, i, *q));
                }
                for (i, q) in take {
                    let i = item!(i);
                    deltas.push((t, i, -*q));
                    deltas.push((f, i, *q));
                }
                2
            }
            Op::Craft {
                player,
                recipe,
                times,
                ..
            } => {
                let p = player!(player);
                let rc = &cfg.recipes[recipe];
                for (i, q) in &rc.inputs {
                    deltas.push((p, item!(i), -*q * times));
                }
                for (i, q) in &rc.outputs {
                    deltas.push((p, item!(i), *q * times));
                }
                3
            }
        };
        // Net per (player, item).
        deltas.sort_unstable_by_key(|d| (d.0, d.1));
        net.clear();
        for &(p, i, d) in &deltas {
            match net.last_mut() {
                Some(last) if last.0 == p && last.1 == i => last.2 += d,
                _ => net.push((p, i, d)),
            }
        }
        // The reference reports the first failure in (player, item) name order.
        let mut failure: Option<(&str, &str, String, String)> = None;
        for &(p, i, d) in &net {
            let slot = inv[p as usize].get(i as usize).copied().unwrap_or_default();
            let after = slot.qty + d;
            let (pn, iname) = (players.names[p as usize], items.names[i as usize]);
            let candidate = if after < 0 {
                let at = slot.debit_at as usize;
                let ds = at > 0 && idx - (at - 1) <= cfg.double_spend_window && slot.before >= -d;
                let detail = format!("{pn} needs {} {iname}, has {}", -d, slot.qty);
                Some(if ds {
                    (
                        "double_spend".to_string(),
                        format!("{detail}; funds already spent by op #{}", at - 1),
                    )
                } else {
                    ("insufficient".to_string(), detail)
                })
            } else if after > limits[i as usize] {
                Some((
                    "stack_overflow".to_string(),
                    format!(
                        "{pn} would hold {after} {iname} (limit {})",
                        limits[i as usize]
                    ),
                ))
            } else {
                None
            };
            if let Some((k, det)) = candidate {
                if failure.as_ref().is_none_or(|f| (pn, iname) < (f.0, f.1)) {
                    failure = Some((pn, iname, k, det));
                }
            }
        }
        if let Some((_, _, kind, detail)) = failure {
            if kind == "double_spend" {
                r.double_spends += 1;
            } else {
                r.rejected += 1;
            }
            push_incident(&mut r, idx, op.key(), &kind, detail);
            continue;
        }
        for &(p, i, d) in &net {
            let row = &mut inv[p as usize];
            if row.len() <= i as usize {
                row.resize(i as usize + 1, Slot::default());
            }
            let slot = &mut row[i as usize];
            if d < 0 {
                slot.debit_at = idx as u32 + 1;
                slot.before = slot.qty;
            }
            slot.qty += d;
        }
        // Ledger: grants and craft outputs mint, consumes and craft inputs burn.
        match kind {
            0 => deltas.iter().for_each(|&(_, i, d)| minted[i as usize] += d),
            1 => deltas.iter().for_each(|&(_, i, d)| burned[i as usize] -= d),
            3 => deltas.iter().for_each(|&(_, i, d)| {
                if d < 0 {
                    burned[i as usize] -= d
                } else {
                    minted[i as usize] += d
                }
            }),
            _ => {}
        }
        applied[kind] += 1;
    }
    for (k, n) in ["grant", "consume", "trade", "craft"].iter().zip(applied) {
        if n > 0 {
            r.applied.insert(k.to_string(), n);
        }
    }
    for (i, name) in items.names.iter().enumerate() {
        if minted[i] != 0 {
            r.minted.insert(name.to_string(), minted[i]);
        }
        if burned[i] != 0 {
            r.burned.insert(name.to_string(), burned[i]);
        }
    }
    let mut state = State::new();
    for (p, row) in inv.iter().enumerate() {
        let m: BTreeMap<String, i64> = row
            .iter()
            .enumerate()
            .filter(|(_, s)| s.qty != 0)
            .map(|(i, s)| (items.names[i].to_string(), s.qty))
            .collect();
        if !m.is_empty() {
            state.insert(players.names[p].to_string(), m);
        }
    }
    finish(&mut r, &state);
    (r, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(v: &[(&str, i64)]) -> Items {
        v.iter().map(|(k, q)| (k.to_string(), *q)).collect()
    }

    fn grant(key: &str, p: &str, v: &[(&str, i64)]) -> Op {
        Op::Grant {
            key: key.into(),
            player: p.into(),
            items: items(v),
        }
    }

    #[test]
    fn replay_and_conflict() {
        let ops = vec![
            grant("a", "p1", &[("gold", 10)]),
            grant("a", "p1", &[("gold", 10)]),
            grant("a", "p1", &[("gold", 99)]),
        ];
        let (r, s) = replay_reference(&ops, &Config::default());
        assert_eq!(r.replayed, 1);
        assert_eq!(r.key_conflicts, 1);
        assert_eq!(s["p1"]["gold"], 10);
        assert!(!r.ok(false));
    }

    #[test]
    fn double_spend_detected_and_conserved() {
        let ops = vec![
            grant("g", "p1", &[("gold", 10)]),
            Op::Consume {
                key: "c1".into(),
                player: "p1".into(),
                items: items(&[("gold", 8)]),
            },
            Op::Consume {
                key: "c2".into(),
                player: "p1".into(),
                items: items(&[("gold", 8)]),
            },
            Op::Consume {
                key: "c3".into(),
                player: "p2".into(),
                items: items(&[("gold", 1)]),
            },
        ];
        let (r, s) = replay_reference(&ops, &Config::default());
        assert_eq!(r.double_spends, 1);
        assert_eq!(r.rejected, 1, "p2 never had gold: plain insufficient");
        assert_eq!(s["p1"]["gold"], 2);
        assert_eq!(r.violations, 0);
    }

    #[test]
    fn trade_and_craft_are_atomic() {
        let cfg = demo_config();
        let ops = vec![
            grant("g1", "a", &[("iron", 3), ("wood", 1)]),
            grant("g2", "b", &[("gold", 5)]),
            Op::Craft {
                key: "c".into(),
                player: "a".into(),
                recipe: "iron_sword".into(),
                times: 1,
            },
            Op::Trade {
                key: "t1".into(),
                from: "a".into(),
                to: "b".into(),
                give: items(&[("iron_sword", 1)]),
                take: items(&[("gold", 50)]),
            },
            Op::Trade {
                key: "t2".into(),
                from: "a".into(),
                to: "b".into(),
                give: items(&[("iron_sword", 1)]),
                take: items(&[("gold", 5)]),
            },
        ];
        let (r, s) = replay_reference(&ops, &cfg);
        assert_eq!(r.applied["trade"], 1);
        assert_eq!(s["a"]["gold"], 5);
        assert_eq!(s["b"]["iron_sword"], 1);
        assert_eq!(r.violations, 0);
    }

    #[test]
    fn optimised_replay_matches_reference() {
        for seed in 1..6 {
            let p = GenParams {
                players: 40,
                ops: 4000,
                duplicate_rate: 0.05,
                conflict_rate: 0.01,
                overspend_rate: 0.1,
            };
            let ops = generate(&p, seed).unwrap();
            let mut cfg = demo_config();
            cfg.stack_limits.insert("gold".into(), 120);
            let (a, sa) = replay_reference(&ops, &cfg);
            let (b, sb) = replay(&ops, &cfg);
            assert_eq!(a, b, "seed {seed}");
            assert_eq!(sa, sb);
            assert!(a.double_spends > 0 && a.key_conflicts > 0);
            assert!(a.incidents.iter().any(|i| i.kind == "stack_overflow"));
            assert_eq!(ops[0].fingerprint(), ops[0].fingerprint_fast());
        }
    }

    #[test]
    fn snapshot_diff_flags_negative() {
        let mut snap = State::new();
        snap.entry("p".into())
            .or_default()
            .insert("gold".into(), -3);
        let d = diff_snapshot(&State::new(), &snap);
        assert!(d[0].contains("negative"));
    }
}
