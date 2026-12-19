//! Exactly-once purchase → grant pipeline simulator over an at-least-once
//! queue (duplicates, reordering, visibility-timeout redelivery) with producer
//! and consumer crashes, comparing consumer/producer strategies.

use crate::common::{invalid, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    /// Dual-write producer; consumer grants then acks, no dedup.
    Naive,
    /// Consumer checks dedup table, grants, then records the key (non-atomic).
    DedupCheck,
    /// Consumer records the key first, then grants (non-atomic).
    DedupFirst,
    /// Consumer inserts key + grant in one transaction; dual-write producer.
    Atomic,
    /// Transactional outbox producer + atomic consumer.
    Outbox,
}

pub const ALL: [Strategy; 5] = [
    Strategy::Naive,
    Strategy::DedupCheck,
    Strategy::DedupFirst,
    Strategy::Atomic,
    Strategy::Outbox,
];

#[derive(Debug, Clone, Serialize)]
pub struct Params {
    pub purchases: usize,
    pub consumers: usize,
    /// Chance the queue delivers an extra copy of a message.
    pub dup_rate: f64,
    /// Chance the producer crashes between DB commit and publish (or publish and mark-sent).
    pub producer_crash: f64,
    /// Chance a consumer crashes between any two of its steps.
    pub consumer_crash: f64,
    /// Mean queue delay (ms); exponential, so messages reorder.
    pub mean_delay_ms: f64,
    pub visibility_timeout_ms: u64,
    /// Time per consumer step (ms).
    pub step_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Outcome {
    pub committed: usize,
    pub granted: usize,
    pub lost: usize,
    pub duplicated: usize,
    pub messages_published: usize,
    pub deliveries: usize,
    pub redeliveries: usize,
    pub consumer_crashes: usize,
    pub producer_crashes: usize,
    pub end_ms: u64,
}

impl Outcome {
    pub fn exactly_once(&self) -> bool {
        self.lost == 0 && self.duplicated == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ev {
    Purchase(u32),
    RelayTick,
    Arrive(u32),
    Step {
        consumer: u32,
        delivery: u32,
        step: u8,
    },
    Timeout(u32),
    Restart(u32),
}

struct Delivery {
    purchase: u32,
    acked: bool,
}

/// Run one strategy. Deterministic for a given seed.
pub fn simulate(strategy: Strategy, p: &Params, seed: u64) -> Result<Outcome> {
    if p.consumers == 0 || p.purchases == 0 || p.visibility_timeout_ms == 0 {
        return Err(invalid(
            "purchases, consumers and visibility timeout must be > 0",
        ));
    }
    let mut rng = Rng::new(seed);
    let mut q: BinaryHeap<Reverse<(u64, u64, Ev)>> = BinaryHeap::new();
    let mut seq = 0u64;
    let mut push = |q: &mut BinaryHeap<Reverse<(u64, u64, Ev)>>, t: u64, e: Ev| {
        seq += 1;
        q.push(Reverse((t, seq, e)));
    };
    // Purchases arrive ~ every 5 ms on average.
    let mut t = 0f64;
    for i in 0..p.purchases as u32 {
        t += rng.exp(5.0);
        push(&mut q, t as u64, Ev::Purchase(i));
    }
    let last_purchase = t as u64;
    let outbox_mode = strategy == Strategy::Outbox;
    if outbox_mode {
        push(&mut q, 10, Ev::RelayTick);
    }
    let mut o = Outcome::default();
    let mut committed: HashSet<u32> = HashSet::new();
    let mut grants: BTreeMap<u32, u32> = BTreeMap::new();
    let mut dedup: HashSet<u32> = HashSet::new();
    let mut outbox: Vec<u32> = Vec::new();
    let mut deliveries: Vec<Delivery> = Vec::new();
    let mut ready: VecDeque<u32> = VecDeque::new();
    let mut busy = vec![false; p.consumers];
    let mut crashed = vec![false; p.consumers];
    // Pending "check passed" flags for DedupCheck (state kept across steps).
    let mut check_passed: BTreeMap<u32, bool> = BTreeMap::new();

    while let Some(Reverse((now, _, ev))) = q.pop() {
        o.end_ms = now;
        match ev {
            Ev::Purchase(id) => {
                committed.insert(id);
                if outbox_mode {
                    outbox.push(id); // same transaction as the purchase
                } else if rng.chance(p.producer_crash) {
                    o.producer_crashes += 1; // committed, never published
                } else {
                    o.messages_published += 1;
                    publish(&mut q, &mut push, &mut rng, p, now, id);
                }
            }
            Ev::RelayTick => {
                let mut still = Vec::new();
                for id in outbox.drain(..) {
                    o.messages_published += 1;
                    publish(&mut q, &mut push, &mut rng, p, now, id);
                    if rng.chance(p.producer_crash) {
                        o.producer_crashes += 1;
                        still.push(id); // published but not marked sent → republished later
                    }
                }
                outbox = still;
                if now <= last_purchase || !outbox.is_empty() {
                    push(&mut q, now + 10, Ev::RelayTick);
                }
            }
            Ev::Arrive(purchase) => {
                deliveries.push(Delivery {
                    purchase,
                    acked: false,
                });
                ready.push_back((deliveries.len() - 1) as u32);
            }
            Ev::Timeout(d) => {
                if !deliveries[d as usize].acked {
                    o.redeliveries += 1;
                    let purchase = deliveries[d as usize].purchase;
                    deliveries[d as usize].acked = true; // this attempt is abandoned
                    push(&mut q, now, Ev::Arrive(purchase));
                }
            }
            Ev::Restart(c) => {
                crashed[c as usize] = false;
                busy[c as usize] = false;
            }
            Ev::Step {
                consumer,
                delivery,
                step,
            } => {
                let c = consumer as usize;
                if crashed[c] {
                    continue;
                }
                let purchase = deliveries[delivery as usize].purchase;
                let last = step == 3;
                if !last && rng.chance(p.consumer_crash) {
                    o.consumer_crashes += 1;
                    crashed[c] = true;
                    check_passed.remove(&delivery);
                    push(&mut q, now + 50, Ev::Restart(consumer));
                    continue;
                }
                // Steps: 0 = check/claim, 1 = grant, 2 = record, 3 = ack.
                let mut skip_rest = false;
                match (strategy, step) {
                    (Strategy::Naive, 1) => *grants.entry(purchase).or_default() += 1,
                    (Strategy::DedupCheck, 0) => {
                        let fresh = !dedup.contains(&purchase);
                        check_passed.insert(delivery, fresh);
                        skip_rest = !fresh;
                    }
                    (Strategy::DedupCheck, 1) => {
                        if check_passed.get(&delivery) == Some(&true) {
                            *grants.entry(purchase).or_default() += 1;
                        }
                    }
                    (Strategy::DedupCheck, 2) => {
                        dedup.insert(purchase);
                        check_passed.remove(&delivery);
                    }
                    (Strategy::DedupFirst, 0) => skip_rest = !dedup.insert(purchase),
                    (Strategy::DedupFirst, 1) => *grants.entry(purchase).or_default() += 1,
                    // One transaction: insert-if-absent on the dedup key + the grant.
                    (Strategy::Atomic | Strategy::Outbox, 1) if dedup.insert(purchase) => {
                        *grants.entry(purchase).or_default() += 1
                    }
                    _ => {}
                }
                if last || skip_rest {
                    // Ack (a skipped duplicate is acked straight away).
                    if !deliveries[delivery as usize].acked {
                        deliveries[delivery as usize].acked = true;
                    }
                    busy[c] = false;
                } else {
                    push(
                        &mut q,
                        now + p.step_ms,
                        Ev::Step {
                            consumer,
                            delivery,
                            step: step + 1,
                        },
                    );
                }
            }
        }
        // Dispatch ready deliveries to idle consumers.
        for c in 0..p.consumers {
            if busy[c] || crashed[c] {
                continue;
            }
            let Some(d) = ready.pop_front() else { break };
            busy[c] = true;
            o.deliveries += 1;
            push(
                &mut q,
                now + p.step_ms,
                Ev::Step {
                    consumer: c as u32,
                    delivery: d,
                    step: 0,
                },
            );
            push(&mut q, now + p.visibility_timeout_ms, Ev::Timeout(d));
        }
    }
    o.committed = committed.len();
    o.granted = grants.values().map(|&g| g as usize).sum();
    o.lost = committed
        .iter()
        .filter(|id| !grants.contains_key(id))
        .count();
    o.duplicated = grants.values().map(|&g| g.saturating_sub(1) as usize).sum();
    Ok(o)
}

fn publish(
    q: &mut BinaryHeap<Reverse<(u64, u64, Ev)>>,
    push: &mut impl FnMut(&mut BinaryHeap<Reverse<(u64, u64, Ev)>>, u64, Ev),
    rng: &mut Rng,
    p: &Params,
    now: u64,
    id: u32,
) {
    push(q, now + rng.exp(p.mean_delay_ms) as u64, Ev::Arrive(id));
    if rng.chance(p.dup_rate) {
        push(q, now + rng.exp(p.mean_delay_ms) as u64, Ev::Arrive(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> Params {
        Params {
            purchases: 3000,
            consumers: 3,
            dup_rate: 0.05,
            producer_crash: 0.01,
            consumer_crash: 0.01,
            mean_delay_ms: 20.0,
            visibility_timeout_ms: 200,
            step_ms: 2,
        }
    }

    #[test]
    fn outbox_is_exactly_once() {
        for seed in 1..4 {
            let o = simulate(Strategy::Outbox, &params(), seed).unwrap();
            assert!(o.exactly_once(), "{o:?}");
            assert_eq!(o.committed, 3000);
            assert!(o.redeliveries > 0 && o.producer_crashes > 0);
        }
    }

    #[test]
    fn weaker_strategies_fail_in_their_known_ways() {
        let p = params();
        let naive = simulate(Strategy::Naive, &p, 1).unwrap();
        assert!(naive.duplicated > 0 && naive.lost > 0);
        let first = simulate(Strategy::DedupFirst, &p, 1).unwrap();
        assert!(first.lost > first.duplicated);
        let check = simulate(Strategy::DedupCheck, &p, 1).unwrap();
        assert!(check.duplicated > 0);
        let atomic = simulate(Strategy::Atomic, &p, 1).unwrap();
        assert_eq!(atomic.duplicated, 0);
        assert!(atomic.lost > 0, "dual-write producer still loses purchases");
    }
}
