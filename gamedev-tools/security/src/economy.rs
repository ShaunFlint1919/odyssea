//! Economy transaction-log auditor: replays a ledger in time order and flags
//! negative balances, currency/items created without a source event (or with
//! a reused one), duplicated items (dupe exploits) and trade rings: strongly
//! connected components of transfers among freshly created accounts.

use crate::common::{FxMap, FxSet, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// Creation time (seconds, same clock as transactions).
    pub created: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxKind {
    Mint,
    Transfer,
    Burn,
    ItemCreate,
    ItemTransfer,
    ItemDestroy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tx {
    pub id: String,
    pub t: u64,
    pub kind: TxKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Currency amount (or declared value of an item).
    #[serde(default)]
    pub amount: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Server-side event (quest reward, drop roll, receipt) that justifies a mint/create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EconomyLog {
    pub accounts: Vec<Account>,
    /// Known server source events.
    pub events: Vec<String>,
    pub txs: Vec<Tx>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditParams {
    /// Accounts younger than this (seconds) at transfer time are "new".
    pub new_account_secs: u64,
    /// Minimum ring size (accounts) to report.
    pub min_ring: usize,
    /// Minimum total currency flowing around a ring.
    pub min_ring_flow: i64,
}

impl Default for AuditParams {
    fn default() -> Self {
        AuditParams {
            new_account_secs: 7 * 86_400,
            min_ring: 3,
            min_ring_flow: 1_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "finding", rename_all = "snake_case")]
pub enum Finding {
    NegativeBalance {
        tx: String,
        account: String,
        balance: i64,
    },
    UnsourcedMint {
        tx: String,
        account: String,
        amount: i64,
    },
    SourceReused {
        tx: String,
        source: String,
        first_tx: String,
    },
    DuplicateItem {
        tx: String,
        item: String,
    },
    PhantomItemTransfer {
        tx: String,
        item: String,
        from: String,
        owner: Option<String>,
    },
    Malformed {
        tx: String,
        reason: String,
    },
    TradeRing {
        accounts: Vec<String>,
        transfers: usize,
        flow: i64,
    },
}

pub fn audit(log: &EconomyLog, p: &AuditParams) -> Vec<Finding> {
    let mut out = Vec::new();
    let created: FxMap<&str, u64> = log
        .accounts
        .iter()
        .map(|a| (a.id.as_str(), a.created))
        .collect();
    let events: FxSet<&str> = log.events.iter().map(String::as_str).collect();
    let mut used_sources: FxMap<&str, &str> = FxMap::default();
    let mut bal: FxMap<&str, i64> = FxMap::default();
    let mut owner: FxMap<&str, &str> = FxMap::default();
    let mut ever: FxSet<&str> = FxSet::default();
    // Edges among new accounts: (from, to) -> (count, flow)
    let mut edges: BTreeMap<(&str, &str), (usize, i64)> = BTreeMap::new();
    let mut txs: Vec<&Tx> = log.txs.iter().collect();
    txs.sort_by(|a, b| a.t.cmp(&b.t).then_with(|| a.id.cmp(&b.id)));
    let is_new = |acc: &str, t: u64| {
        created
            .get(acc)
            .is_some_and(|&c| t.saturating_sub(c) < p.new_account_secs)
    };
    let bad = |tx: &Tx, r: &str| Finding::Malformed {
        tx: tx.id.clone(),
        reason: r.into(),
    };

    for tx in txs {
        let (from, to) = (tx.from.as_deref(), tx.to.as_deref());
        if tx.amount < 0 {
            out.push(bad(tx, "negative amount"));
            continue;
        }
        if matches!(tx.kind, TxKind::Mint | TxKind::ItemCreate) {
            match tx.source.as_deref() {
                Some(s) if events.contains(s) => {
                    if let Some(first) = used_sources.insert(s, &tx.id) {
                        out.push(Finding::SourceReused {
                            tx: tx.id.clone(),
                            source: s.into(),
                            first_tx: first.into(),
                        });
                    }
                }
                _ => out.push(Finding::UnsourcedMint {
                    tx: tx.id.clone(),
                    account: to.unwrap_or("?").into(),
                    amount: tx.amount,
                }),
            }
        }
        match tx.kind {
            TxKind::Mint => match to {
                Some(t) => *bal.entry(t).or_default() += tx.amount,
                None => out.push(bad(tx, "mint without recipient")),
            },
            TxKind::Transfer | TxKind::Burn => {
                let Some(f) = from else {
                    out.push(bad(tx, "debit without sender"));
                    continue;
                };
                let b = bal.entry(f).or_default();
                *b -= tx.amount;
                if *b < 0 {
                    out.push(Finding::NegativeBalance {
                        tx: tx.id.clone(),
                        account: f.into(),
                        balance: *b,
                    });
                }
                if tx.kind == TxKind::Transfer {
                    let Some(t) = to else {
                        out.push(bad(tx, "transfer without recipient"));
                        continue;
                    };
                    *bal.entry(t).or_default() += tx.amount;
                    if is_new(f, tx.t) && is_new(t, tx.t) && f != t {
                        let e = edges.entry((f, t)).or_default();
                        e.0 += 1;
                        e.1 += tx.amount;
                    }
                }
            }
            TxKind::ItemCreate | TxKind::ItemTransfer | TxKind::ItemDestroy => {
                let Some(item) = tx.item.as_deref() else {
                    out.push(bad(tx, "item transaction without item id"));
                    continue;
                };
                match tx.kind {
                    TxKind::ItemCreate => {
                        if !ever.insert(item) {
                            out.push(Finding::DuplicateItem {
                                tx: tx.id.clone(),
                                item: item.into(),
                            });
                        }
                        if let Some(t) = to {
                            owner.insert(item, t);
                        }
                    }
                    _ => {
                        let f = from.unwrap_or("?");
                        let cur = owner.get(item).copied();
                        if cur != Some(f) {
                            out.push(Finding::PhantomItemTransfer {
                                tx: tx.id.clone(),
                                item: item.into(),
                                from: f.into(),
                                owner: cur.map(String::from),
                            });
                        }
                        if tx.kind == TxKind::ItemTransfer {
                            if let Some(t) = to {
                                owner.insert(item, t);
                                if is_new(f, tx.t) && is_new(t, tx.t) && f != t {
                                    let e = edges.entry((f, t)).or_default();
                                    e.0 += 1;
                                    e.1 += tx.amount;
                                }
                            }
                        } else {
                            owner.remove(item);
                        }
                    }
                }
            }
        }
    }
    for comp in strongly_connected(&edges) {
        if comp.len() < p.min_ring {
            continue;
        }
        let set: BTreeSet<&str> = comp.iter().copied().collect();
        let (mut n, mut flow) = (0, 0);
        for ((a, b), (c, f)) in &edges {
            if set.contains(a) && set.contains(b) {
                n += c;
                flow += f;
            }
        }
        if flow >= p.min_ring_flow {
            out.push(Finding::TradeRing {
                accounts: set.into_iter().map(String::from).collect(),
                transfers: n,
                flow,
            });
        }
    }
    out
}

/// Iterative Tarjan SCC over a directed edge map.
pub fn strongly_connected<'a, V>(edges: &BTreeMap<(&'a str, &'a str), V>) -> Vec<Vec<&'a str>> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(a, b) in edges.keys() {
        adj.entry(a).or_default().push(b);
        adj.entry(b).or_default();
    }
    let nodes: Vec<&str> = adj.keys().copied().collect();
    let mut index: FxMap<&str, usize> = FxMap::default();
    let mut low: FxMap<&str, usize> = FxMap::default();
    let mut on_stack: FxSet<&str> = FxSet::default();
    let mut stack: Vec<&str> = Vec::new();
    let mut comps = Vec::new();
    let mut next = 0;
    for &root in &nodes {
        if index.contains_key(root) {
            continue;
        }
        let mut call: Vec<(&str, usize)> = vec![(root, 0)];
        index.insert(root, next);
        low.insert(root, next);
        next += 1;
        stack.push(root);
        on_stack.insert(root);
        while let Some(&mut (v, ref mut i)) = call.last_mut() {
            if let Some(&w) = adj[v].get(*i) {
                *i += 1;
                if !index.contains_key(w) {
                    index.insert(w, next);
                    low.insert(w, next);
                    next += 1;
                    stack.push(w);
                    on_stack.insert(w);
                    call.push((w, 0));
                } else if on_stack.contains(w) {
                    let lw = index[w].min(low[v]);
                    low.insert(v, lw);
                }
            } else {
                call.pop();
                if let Some(&(parent, _)) = call.last() {
                    let lp = low[parent].min(low[v]);
                    low.insert(parent, lp);
                }
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        on_stack.remove(w);
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    comp.sort();
                    comps.push(comp);
                }
            }
        }
    }
    comps
}

// ---------------------------------------------------------------- generator

/// Legit economy plus optional injected exploits: "dupe", "mint", "ring", "overdraft".
pub fn generate(seed: u64, accounts: usize, txs: usize, exploits: &[&str]) -> EconomyLog {
    let mut rng = Rng::new(seed);
    let day = 86_400u64;
    let now = 60 * day;
    let mut log = EconomyLog::default();
    for i in 0..accounts {
        log.accounts.push(Account {
            id: format!("a{:04}", i + 1),
            created: rng.below(20 * day),
        });
    }
    let mut bal = vec![0i64; accounts];
    let mut items: Vec<(String, usize)> = Vec::new();
    let mut t = 31 * day;
    let mut n = 0usize;
    let mut next_id = |prefix: &str| {
        n += 1;
        format!("{prefix}{n:06}")
    };
    for _ in 0..txs {
        t += rng.below(600) + 1;
        let a = rng.below(accounts as u64) as usize;
        let roll = rng.f64();
        let id = next_id("tx");
        if roll < 0.35 || bal[a] < 10 {
            let ev = next_id("ev");
            let amount = 10 + rng.below(200) as i64;
            log.events.push(ev.clone());
            bal[a] += amount;
            log.txs.push(Tx {
                id,
                t,
                kind: TxKind::Mint,
                from: None,
                to: Some(log.accounts[a].id.clone()),
                amount,
                item: None,
                source: Some(ev),
            });
        } else if roll < 0.6 {
            let b = rng.below(accounts as u64) as usize;
            let amount = 1 + rng.below(bal[a] as u64) as i64;
            bal[a] -= amount;
            bal[b] += amount;
            log.txs.push(Tx {
                id,
                t,
                kind: TxKind::Transfer,
                from: Some(log.accounts[a].id.clone()),
                to: Some(log.accounts[b].id.clone()),
                amount,
                item: None,
                source: None,
            });
        } else if roll < 0.75 {
            let amount = 1 + rng.below(bal[a] as u64) as i64;
            bal[a] -= amount;
            log.txs.push(Tx {
                id,
                t,
                kind: TxKind::Burn,
                from: Some(log.accounts[a].id.clone()),
                to: None,
                amount,
                item: None,
                source: None,
            });
        } else if roll < 0.9 || items.is_empty() {
            let ev = next_id("ev");
            let item = next_id("it");
            log.events.push(ev.clone());
            items.push((item.clone(), a));
            log.txs.push(Tx {
                id,
                t,
                kind: TxKind::ItemCreate,
                from: None,
                to: Some(log.accounts[a].id.clone()),
                amount: 50,
                item: Some(item),
                source: Some(ev),
            });
        } else {
            let k = rng.below(items.len() as u64) as usize;
            let b = rng.below(accounts as u64) as usize;
            let (item, own) = items[k].clone();
            items[k].1 = b;
            log.txs.push(Tx {
                id,
                t,
                kind: TxKind::ItemTransfer,
                from: Some(log.accounts[own].id.clone()),
                to: Some(log.accounts[b].id.clone()),
                amount: 50,
                item: Some(item),
                source: None,
            });
        }
    }
    for ex in exploits {
        t += 60;
        match *ex {
            "dupe" if !items.is_empty() => {
                let (item, own) = items[0].clone();
                for b in [1usize, 2] {
                    let id = next_id("tx");
                    log.txs.push(Tx {
                        id,
                        t,
                        kind: TxKind::ItemTransfer,
                        from: Some(log.accounts[own].id.clone()),
                        to: Some(log.accounts[(own + b) % accounts].id.clone()),
                        amount: 50,
                        item: Some(item.clone()),
                        source: None,
                    });
                }
            }
            "mint" => {
                let id = next_id("tx");
                log.txs.push(Tx {
                    id,
                    t,
                    kind: TxKind::Mint,
                    from: None,
                    to: Some(log.accounts[0].id.clone()),
                    amount: 1_000_000,
                    item: None,
                    source: Some("ev-forged".into()),
                });
            }
            "overdraft" => {
                let id = next_id("tx");
                let amount = bal[1] + 5_000;
                log.txs.push(Tx {
                    id,
                    t,
                    kind: TxKind::Transfer,
                    from: Some(log.accounts[1].id.clone()),
                    to: Some(log.accounts[2].id.clone()),
                    amount,
                    item: None,
                    source: None,
                });
            }
            "ring" => {
                let ring: Vec<String> = (0..5).map(|i| format!("r{:02}", i + 1)).collect();
                for r in &ring {
                    log.accounts.push(Account {
                        id: r.clone(),
                        created: now - day,
                    });
                }
                let seed_ev = next_id("ev");
                log.events.push(seed_ev.clone());
                let id = next_id("tx");
                log.txs.push(Tx {
                    id,
                    t: now,
                    kind: TxKind::Mint,
                    from: None,
                    to: Some(ring[0].clone()),
                    amount: 900,
                    item: None,
                    source: Some(seed_ev),
                });
                for lap in 0..4u64 {
                    for i in 0..ring.len() {
                        let id = next_id("tx");
                        let (f, to) = (ring[i].clone(), ring[(i + 1) % ring.len()].clone());
                        log.txs.push(Tx {
                            id,
                            t: now + lap * 300 + i as u64 * 10 + 1,
                            kind: TxKind::Transfer,
                            from: Some(f),
                            to: Some(to),
                            amount: 900,
                            item: None,
                            source: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_economy_has_no_findings() {
        let log = generate(3, 60, 3000, &[]);
        assert_eq!(audit(&log, &AuditParams::default()), vec![]);
    }

    #[test]
    fn each_exploit_is_detected() {
        let log = generate(3, 60, 3000, &["dupe", "mint", "ring", "overdraft"]);
        let f = audit(&log, &AuditParams::default());
        assert!(f
            .iter()
            .any(|x| matches!(x, Finding::PhantomItemTransfer { .. })));
        assert!(f.iter().any(|x| matches!(
            x,
            Finding::UnsourcedMint {
                amount: 1_000_000,
                ..
            }
        )));
        assert!(f
            .iter()
            .any(|x| matches!(x, Finding::NegativeBalance { .. })));
        let ring = f.iter().find_map(|x| match x {
            Finding::TradeRing { accounts, .. } => Some(accounts.clone()),
            _ => None,
        });
        assert_eq!(ring.unwrap().len(), 5);
    }

    #[test]
    fn tarjan_finds_cycles() {
        let mut e = BTreeMap::new();
        for (a, b) in [
            ("a", "b"),
            ("b", "c"),
            ("c", "a"),
            ("c", "d"),
            ("d", "e"),
            ("e", "d"),
        ] {
            e.insert((a, b), ());
        }
        let mut c = strongly_connected(&e);
        c.sort();
        assert_eq!(c, vec![vec!["a", "b", "c"], vec!["d", "e"]]);
    }

    #[test]
    fn reused_source_is_flagged() {
        let mk = |id: &str| Tx {
            id: id.into(),
            t: 1,
            kind: TxKind::Mint,
            from: None,
            to: Some("x".into()),
            amount: 5,
            item: None,
            source: Some("e1".into()),
        };
        let log = EconomyLog {
            accounts: vec![],
            events: vec!["e1".into()],
            txs: vec![mk("t1"), mk("t2")],
        };
        let f = audit(&log, &AuditParams::default());
        assert_eq!(
            f,
            vec![Finding::SourceReused {
                tx: "t2".into(),
                source: "e1".into(),
                first_tx: "t1".into()
            }]
        );
    }
}
