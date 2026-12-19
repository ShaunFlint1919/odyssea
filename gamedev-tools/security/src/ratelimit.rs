//! Rate-limit policy simulator: replays a request log through per-endpoint
//! token-bucket / sliding-log / fixed-window limiters, finds abusive clients
//! and grid-searches limits that block abuse with minimal false positives.

use crate::common::{percentile, FxMap, Rng, SecError};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub t: u64,
    pub client: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestLog {
    /// Optional ground truth: client -> "legit" | "abuser".
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub requests: Vec<Request>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "algo", rename_all = "snake_case")]
pub enum Limit {
    TokenBucket { capacity: f64, refill_per_s: f64 },
    SlidingWindow { window_ms: u64, max: u32 },
    FixedWindow { window_ms: u64, max: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub default: Limit,
    #[serde(default)]
    pub endpoints: BTreeMap<String, Limit>,
    /// Fraction of a client's requests to one endpoint that must be rejected
    /// for the client to be classed as abusive.
    #[serde(default = "default_block_ratio")]
    pub block_ratio: f64,
    #[serde(default = "default_min_rejects")]
    pub min_rejects: u64,
}

fn default_block_ratio() -> f64 {
    0.2
}
fn default_min_rejects() -> u64 {
    5
}

impl Policy {
    pub fn limit_for(&self, ep: &str) -> Limit {
        self.endpoints.get(ep).copied().unwrap_or(self.default)
    }
}

enum State {
    Bucket { tokens: f64, last: u64 },
    Log(VecDeque<u64>),
    Window { start: u64, count: u32 },
}

impl State {
    fn new(l: &Limit, t: u64) -> State {
        match *l {
            Limit::TokenBucket { capacity, .. } => State::Bucket {
                tokens: capacity,
                last: t,
            },
            Limit::SlidingWindow { .. } => State::Log(VecDeque::new()),
            Limit::FixedWindow { window_ms, .. } => State::Window {
                start: t - t % window_ms.max(1),
                count: 0,
            },
        }
    }

    /// Returns true if the request is admitted.
    fn admit(&mut self, l: &Limit, t: u64) -> bool {
        match (self, *l) {
            (
                State::Bucket { tokens, last },
                Limit::TokenBucket {
                    capacity,
                    refill_per_s,
                },
            ) => {
                *tokens = (*tokens + (t.saturating_sub(*last)) as f64 / 1000.0 * refill_per_s)
                    .min(capacity);
                *last = t;
                if *tokens >= 1.0 {
                    *tokens -= 1.0;
                    true
                } else {
                    false
                }
            }
            (State::Log(q), Limit::SlidingWindow { window_ms, max }) => {
                while q.front().is_some_and(|&f| f + window_ms <= t) {
                    q.pop_front();
                }
                if (q.len() as u32) < max {
                    q.push_back(t);
                    true
                } else {
                    false
                }
            }
            (State::Window { start, count }, Limit::FixedWindow { window_ms, max }) => {
                let w = window_ms.max(1);
                if t >= *start + w {
                    *start = t - t % w;
                    *count = 0;
                }
                if *count < max {
                    *count += 1;
                    true
                } else {
                    false
                }
            }
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    pub total: u64,
    pub rejected: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientReport {
    pub client: String,
    pub label: Option<String>,
    pub total: u64,
    pub rejected: u64,
    pub worst_endpoint: String,
    pub worst_ratio: f64,
    pub abusive: bool,
}

/// Simulate; returns per (client, endpoint) counts. Requests must be sorted by time.
pub fn simulate(
    reqs: &[&Request],
    limit: impl Fn(&str) -> Limit,
) -> HashMap<(String, String), Counts> {
    // One slot per distinct (client, endpoint); strings are only allocated
    // once per slot, not per request.
    let mut slot_of: FxMap<(&str, &str), usize> = FxMap::default();
    let mut slots: Vec<((&str, &str), Limit, State, Counts)> = Vec::new();
    for r in reqs {
        let key = (r.client.as_str(), r.endpoint.as_str());
        let i = *slot_of.entry(key).or_insert_with(|| {
            let l = limit(&r.endpoint);
            slots.push((key, l, State::new(&l, r.t), Counts::default()));
            slots.len() - 1
        });
        let (_, l, st, c) = &mut slots[i];
        let ok = st.admit(l, r.t);
        c.total += 1;
        if !ok {
            c.rejected += 1;
        }
    }
    slots
        .into_iter()
        .map(|((cl, ep), _, _, c)| ((cl.to_string(), ep.to_string()), c))
        .collect()
}

pub fn sorted(log: &RequestLog) -> Vec<&Request> {
    let mut v: Vec<&Request> = log.requests.iter().collect();
    v.sort_by_key(|r| r.t);
    v
}

pub fn classify(log: &RequestLog, p: &Policy) -> Vec<ClientReport> {
    let reqs = sorted(log);
    let mut counts: Vec<((String, String), Counts)> =
        simulate(&reqs, |ep| p.limit_for(ep)).into_iter().collect();
    // Visit (client, endpoint) in sorted order so ties for the worst
    // endpoint resolve the same way on every run.
    counts.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut per: BTreeMap<String, ClientReport> = BTreeMap::new();
    for ((client, ep), c) in counts {
        let e = per.entry(client.clone()).or_insert_with(|| ClientReport {
            label: log.labels.get(&client).cloned(),
            client,
            total: 0,
            rejected: 0,
            worst_endpoint: String::new(),
            worst_ratio: 0.0,
            abusive: false,
        });
        e.total += c.total;
        e.rejected += c.rejected;
        let ratio = c.rejected as f64 / c.total as f64;
        if ratio > e.worst_ratio || (ratio == e.worst_ratio && e.worst_endpoint.is_empty()) {
            e.worst_ratio = ratio;
            e.worst_endpoint = ep.clone();
        }
        if ratio >= p.block_ratio && c.rejected >= p.min_rejects {
            e.abusive = true;
        }
    }
    per.into_values().collect()
}

/// Which clients count as legitimate for tuning: labels if present, else
/// clients whose request volume is at most 3x the median client volume.
pub fn legit_set(log: &RequestLog) -> std::collections::HashSet<String> {
    if !log.labels.is_empty() {
        return log
            .labels
            .iter()
            .filter(|(_, l)| l.as_str() == "legit")
            .map(|(c, _)| c.clone())
            .collect();
    }
    let mut vol: HashMap<&str, f64> = HashMap::new();
    for r in &log.requests {
        *vol.entry(&r.client).or_default() += 1.0;
    }
    let med = percentile(&vol.values().copied().collect::<Vec<_>>(), 50.0);
    vol.into_iter()
        .filter(|(_, v)| *v <= med * 3.0)
        .map(|(c, _)| c.to_string())
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct TuneResult {
    pub endpoint: String,
    pub limit: Limit,
    pub legit_reject_rate: f64,
    pub abuse_reject_rate: f64,
    pub candidates: usize,
}

/// Replay one endpoint's requests through a limiter per client; returns
/// (legit rejections, other rejections). Same arithmetic as [`simulate`].
fn replay_bucket(sub: &[(u64, u32)], is_legit: &[bool], l: &Limit) -> (u64, u64) {
    let (mut lr, mut ar) = (0u64, 0u64);
    if let Limit::TokenBucket {
        capacity,
        refill_per_s,
    } = *l
    {
        // Specialised token bucket: (tokens, last, started) per client.
        let mut st: Vec<(f64, u64, bool)> = vec![(0.0, 0, false); is_legit.len()];
        for &(t, c) in sub {
            let (tokens, last, started) = &mut st[c as usize];
            if !*started {
                *tokens = capacity;
                *last = t;
                *started = true;
            }
            *tokens =
                (*tokens + (t.saturating_sub(*last)) as f64 / 1000.0 * refill_per_s).min(capacity);
            *last = t;
            if *tokens >= 1.0 {
                *tokens -= 1.0;
            } else if is_legit[c as usize] {
                lr += 1;
            } else {
                ar += 1;
            }
        }
        return (lr, ar);
    }
    let mut states: Vec<Option<State>> = Vec::new();
    states.resize_with(is_legit.len(), || None);
    for &(t, c) in sub {
        let st = states[c as usize].get_or_insert_with(|| State::new(l, t));
        if !st.admit(l, t) {
            if is_legit[c as usize] {
                lr += 1;
            } else {
                ar += 1;
            }
        }
    }
    (lr, ar)
}

/// Grid-search a token bucket per endpoint: among candidates whose legit
/// request rejection rate is <= `max_fp`, maximise abuse rejection, then
/// prefer the tightest (smallest capacity, then refill).
pub fn tune(log: &RequestLog, max_fp: f64) -> Result<Vec<TuneResult>, SecError> {
    let legit = legit_set(log);
    if legit.is_empty() {
        return Err(SecError::Invalid(
            "no legitimate clients to tune against".into(),
        ));
    }
    let reqs = sorted(log);
    let mut eps: Vec<&str> = reqs.iter().map(|r| r.endpoint.as_str()).collect();
    eps.sort_unstable();
    eps.dedup();
    let caps = [2.0, 3.0, 5.0, 8.0, 12.0, 20.0, 30.0, 50.0, 80.0, 120.0];
    let refills = [0.1, 0.2, 0.5, 1.0, 2.0, 3.0, 5.0, 8.0, 12.0, 20.0, 30.0];
    let mut out = Vec::new();
    for ep in eps {
        // Requests to this endpoint as (time, dense client index), plus
        // whether each client is legitimate.
        let mut client_ix: FxMap<&str, u32> = FxMap::default();
        let mut is_legit: Vec<bool> = Vec::new();
        let sub: Vec<(u64, u32)> = reqs
            .iter()
            .filter(|r| r.endpoint == ep)
            .map(|r| {
                let c = *client_ix.entry(r.client.as_str()).or_insert_with(|| {
                    is_legit.push(legit.contains(&r.client));
                    is_legit.len() as u32 - 1
                });
                (r.t, c)
            })
            .collect();
        let lt = sub.iter().filter(|r| is_legit[r.1 as usize]).count() as u64;
        let at = sub.len() as u64 - lt;
        let grid: Vec<Limit> = caps
            .iter()
            .flat_map(|&c| {
                refills.iter().map(move |&r| Limit::TokenBucket {
                    capacity: c,
                    refill_per_s: r,
                })
            })
            .collect();
        let scored: Vec<(Limit, f64, f64)> = grid
            .par_iter()
            .map(|l| {
                let (lr, ar) = replay_bucket(&sub, &is_legit, l);
                (
                    *l,
                    lr as f64 / lt.max(1) as f64,
                    ar as f64 / at.max(1) as f64,
                )
            })
            .collect();
        let key = |l: &Limit| match *l {
            Limit::TokenBucket {
                capacity,
                refill_per_s,
            } => (capacity, refill_per_s),
            _ => (0.0, 0.0),
        };
        let best = scored
            .iter()
            .filter(|s| s.1 <= max_fp)
            .max_by(|a, b| {
                a.2.total_cmp(&b.2)
                    .then_with(|| key(&b.0).0.total_cmp(&key(&a.0).0))
                    .then_with(|| key(&b.0).1.total_cmp(&key(&a.0).1))
            })
            .or_else(|| scored.iter().min_by(|a, b| a.1.total_cmp(&b.1)))
            .copied();
        if let Some((limit, fp, ab)) = best {
            out.push(TuneResult {
                endpoint: ep.to_string(),
                limit,
                legit_reject_rate: fp,
                abuse_reject_rate: ab,
                candidates: scored.len(),
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- generator

fn poisson(rng: &mut Rng, rate_per_s: f64, from_ms: f64, to_ms: f64, out: &mut Vec<u64>) {
    let mut t = from_ms;
    loop {
        t += -(1.0 - rng.f64()).ln() / rate_per_s * 1000.0;
        if t >= to_ms {
            break;
        }
        out.push(t as u64);
    }
}

/// Legit players plus optional abusers ("stuffer", "spammer", "scraper", "flooder").
pub fn generate(seed: u64, legit: usize, abusers: &[&str], secs: f64) -> RequestLog {
    let mut rng = Rng::new(seed);
    let end = secs * 1000.0;
    let mut log = RequestLog::default();
    let push = |log: &mut RequestLog, client: &str, ep: &str, ts: Vec<u64>| {
        for t in ts {
            log.requests.push(Request {
                t,
                client: client.into(),
                endpoint: ep.into(),
            });
        }
    };
    for i in 0..legit {
        let id = format!("c{:03}", i + 1);
        let mut ts = Vec::new();
        let join = rng.range(0.0, end * 0.2);
        ts.push(join as u64);
        if rng.chance(0.2) {
            ts.push(join as u64 + 2000); // password typo retry
        }
        push(&mut log, &id, "login", std::mem::take(&mut ts));
        let move_rate = rng.range(5.0, 9.0);
        poisson(&mut rng, move_rate, join, end, &mut ts);
        push(&mut log, &id, "move", std::mem::take(&mut ts));
        let mut chat = Vec::new();
        poisson(&mut rng, 0.05, join, end, &mut chat);
        for c in chat {
            for k in 0..(1 + rng.below(3)) {
                ts.push(c + k * 900);
            }
        }
        push(&mut log, &id, "chat", std::mem::take(&mut ts));
        poisson(&mut rng, 0.03, join, end, &mut ts);
        push(&mut log, &id, "shop", std::mem::take(&mut ts));
        log.labels.insert(id, "legit".into());
    }
    for (i, kind) in abusers.iter().enumerate() {
        let id = format!("x{:03}", i + 1);
        let mut ts = Vec::new();
        let (ep, rate) = match *kind {
            "stuffer" => ("login", 4.0),
            "spammer" => ("chat", 3.0),
            "scraper" => ("shop", 8.0),
            _ => ("move", 60.0),
        };
        let start = rng.range(0.0, end * 0.3);
        poisson(&mut rng, rate, start, end, &mut ts);
        push(&mut log, &id, ep, std::mem::take(&mut ts));
        log.labels.insert(id, "abuser".into());
    }
    log.requests
        .sort_by(|a, b| a.t.cmp(&b.t).then_with(|| a.client.cmp(&b.client)));
    log
}

pub fn default_policy() -> Policy {
    let mut endpoints = BTreeMap::new();
    endpoints.insert(
        "login".into(),
        Limit::SlidingWindow {
            window_ms: 60_000,
            max: 5,
        },
    );
    endpoints.insert(
        "move".into(),
        Limit::TokenBucket {
            capacity: 30.0,
            refill_per_s: 15.0,
        },
    );
    endpoints.insert(
        "chat".into(),
        Limit::SlidingWindow {
            window_ms: 10_000,
            max: 8,
        },
    );
    endpoints.insert(
        "shop".into(),
        Limit::TokenBucket {
            capacity: 5.0,
            refill_per_s: 1.0,
        },
    );
    Policy {
        default: Limit::FixedWindow {
            window_ms: 1000,
            max: 20,
        },
        endpoints,
        block_ratio: 0.2,
        min_rejects: 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiters_admit_expected_counts() {
        let reqs: Vec<Request> = (0..100)
            .map(|i| Request {
                t: i * 10,
                client: "a".into(),
                endpoint: "e".into(),
            })
            .collect();
        let refs: Vec<&Request> = reqs.iter().collect();
        // 1 s of traffic at 100 rps: bucket cap 10 + ~1s*5/s refill ≈ 14-15 admitted.
        let c = simulate(&refs, |_| Limit::TokenBucket {
            capacity: 10.0,
            refill_per_s: 5.0,
        });
        let adm = 100 - c[&("a".to_string(), "e".to_string())].rejected;
        assert!((14..=15).contains(&adm), "{adm}");
        let c = simulate(&refs, |_| Limit::SlidingWindow {
            window_ms: 500,
            max: 10,
        });
        assert_eq!(100 - c[&("a".to_string(), "e".to_string())].rejected, 20);
        let c = simulate(&refs, |_| Limit::FixedWindow {
            window_ms: 250,
            max: 3,
        });
        assert_eq!(100 - c[&("a".to_string(), "e".to_string())].rejected, 12);
    }

    #[test]
    fn default_policy_separates_abusers() {
        let log = generate(5, 30, &["stuffer", "spammer", "scraper", "flooder"], 120.0);
        let rep = classify(&log, &default_policy());
        for r in rep {
            assert_eq!(r.abusive, r.label.as_deref() == Some("abuser"), "{r:?}");
        }
    }

    #[test]
    fn tuning_respects_fp_budget() {
        let log = generate(8, 20, &["spammer", "scraper"], 90.0);
        let res = tune(&log, 0.0).unwrap();
        for t in &res {
            assert_eq!(t.legit_reject_rate, 0.0, "{t:?}");
        }
        let chat = res.iter().find(|t| t.endpoint == "chat").unwrap();
        assert!(chat.abuse_reject_rate > 0.5, "{chat:?}");
    }
}
