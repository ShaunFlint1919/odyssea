//! Scenario-based load testing: TOML scenarios (login → fetch inventory →
//! play → submit score), a local stub game service on 127.0.0.1 with a worker
//! pool and seeded latency, a concurrency-ramping virtual-user runner with
//! SLO checks, and an offline capacity planner (Little's law / utilisation).

use crate::common::{invalid, percentile, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpKind {
    Login,
    Inventory,
    Score,
    /// Client-side think time (no request).
    Sleep,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub op: OpKind,
    #[serde(default)]
    pub ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stage {
    pub users: usize,
    pub seconds: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    /// Requests processed concurrently; the rest queue.
    pub workers: usize,
    /// Mean service time per op (ms), exponentially distributed.
    pub latency_ms: BTreeMap<String, f64>,
    #[serde(default)]
    pub error_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Slo {
    pub p99_ms: f64,
    #[serde(default = "one_pct")]
    pub max_error_rate: f64,
}

fn one_pct() -> f64 {
    0.01
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    pub stages: Vec<Stage>,
    pub service: Service,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub slo: BTreeMap<String, Slo>,
}

impl Scenario {
    pub fn validate(&self) -> Result<()> {
        if self.stages.is_empty() || self.steps.is_empty() || self.service.workers == 0 {
            return Err(invalid("need stages, steps and service.workers > 0"));
        }
        if self
            .stages
            .iter()
            .any(|s| s.users > 2000 || s.seconds <= 0.0 || s.seconds > 600.0)
        {
            return Err(invalid(
                "stage users must be <= 2000 and seconds in (0, 600]",
            ));
        }
        if self.steps.first().map(|s| s.op) != Some(OpKind::Login) {
            return Err(invalid("first step must be a login"));
        }
        let names: HashSet<&str> = self.steps.iter().map(|s| s.name.as_str()).collect();
        for k in self.slo.keys() {
            if !names.contains(k.as_str()) {
                return Err(invalid(format!("slo for unknown step {k}")));
            }
        }
        Ok(())
    }
    fn mean_ms(&self, op: OpKind) -> f64 {
        let key = match op {
            OpKind::Login => "login",
            OpKind::Inventory => "inventory",
            OpKind::Score => "score",
            OpKind::Sleep => return 0.0,
        };
        self.service.latency_ms.get(key).copied().unwrap_or(1.0)
    }
}

// ------------------------------------------------------------------ offline plan

#[derive(Debug, Clone, Serialize)]
pub struct StagePlan {
    pub users: usize,
    /// Predicted loop time per user (ms), including queueing once saturated.
    pub loop_ms: f64,
    pub requests_per_s: f64,
    /// Offered load: demand / worker capacity (> 1 means requests queue).
    pub utilization: f64,
    pub saturated: bool,
}

/// Closed-loop asymptotic bounds (operational analysis): with N users, total
/// service demand D per loop and think time Z, throughput is
/// min(N / (D + Z), workers / D) and the loop stretches to max(D + Z, N·D / workers).
pub fn plan(sc: &Scenario, max_util: f64) -> Vec<StagePlan> {
    let d: f64 = sc.steps.iter().map(|s| sc.mean_ms(s.op)).sum();
    let z: f64 = sc
        .steps
        .iter()
        .filter(|s| s.op == OpKind::Sleep)
        .map(|s| s.ms)
        .sum();
    let reqs = sc.steps.iter().filter(|s| s.op != OpKind::Sleep).count() as f64;
    let w = sc.service.workers as f64;
    sc.stages
        .iter()
        .map(|st| {
            let n = st.users as f64;
            let offered = n * d / ((d + z).max(1e-9) * w);
            let loop_ms = (d + z).max(n * d / w);
            let loops_per_s = if loop_ms > 0.0 {
                n * 1000.0 / loop_ms
            } else {
                0.0
            };
            StagePlan {
                users: st.users,
                loop_ms,
                requests_per_s: loops_per_s * reqs,
                utilization: offered,
                saturated: offered > max_util,
            }
        })
        .collect()
}

// ------------------------------------------------------------------ stub service

/// Local stub game service. Protocol: `LOGIN u` → `OK tok`, `INV tok` → `OK n`,
/// `SCORE tok n` → `OK rank`; failures answer `ERR reason`.
pub async fn serve_stub(
    listener: TcpListener,
    svc: Service,
    seed: u64,
    duration: Duration,
) -> std::io::Result<()> {
    let pool = Arc::new(Semaphore::new(svc.workers));
    let tokens: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let svc = Arc::new(svc);
    let deadline = tokio::time::sleep(duration);
    tokio::pin!(deadline);
    let mut conn = 0u64;
    loop {
        tokio::select! {
            _ = &mut deadline => return Ok(()),
            acc = listener.accept() => {
                let (sock, _) = acc?;
                sock.set_nodelay(true)?;
                conn += 1;
                let (pool, tokens, svc) = (pool.clone(), tokens.clone(), svc.clone());
                let rng = Rng::new(seed ^ crate::common::mix64(conn));
                tokio::spawn(async move {
                    let _ = stub_conn(sock, pool, tokens, svc, rng).await;
                });
            }
        }
    }
}

async fn stub_conn(
    sock: TcpStream,
    pool: Arc<Semaphore>,
    tokens: Arc<Mutex<HashSet<String>>>,
    svc: Arc<Service>,
    mut rng: Rng,
) -> std::io::Result<()> {
    let (rd, mut wr) = sock.into_split();
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        let parts: Vec<&str> = line.split_ascii_whitespace().collect();
        let op = match parts.first().copied() {
            Some("LOGIN") => "login",
            Some("INV") => "inventory",
            Some("SCORE") => "score",
            _ => {
                wr.write_all(b"ERR bad request\n").await?;
                continue;
            }
        };
        let mean = svc.latency_ms.get(op).copied().unwrap_or(1.0);
        let work = Duration::from_secs_f64(rng.exp(mean) / 1000.0);
        let fail = rng.chance(svc.error_rate);
        let reply = {
            let _permit = pool.acquire().await.map_err(std::io::Error::other)?;
            tokio::time::sleep(work).await;
            let valid = |t: Option<&&str>| {
                t.is_some_and(|t| {
                    tokens
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(*t)
                })
            };
            if fail {
                "ERR internal\n".to_string()
            } else {
                match op {
                    "login" => {
                        let tok = format!("t{:016x}", rng.next_u64());
                        tokens
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(tok.clone());
                        format!("OK {tok}\n")
                    }
                    "inventory" if valid(parts.get(1)) => format!("OK {}\n", rng.below(64)),
                    "score"
                        if valid(parts.get(1))
                            && parts.get(2).is_some_and(|n| n.parse::<u64>().is_ok()) =>
                    {
                        format!("OK {}\n", rng.below(100_000))
                    }
                    _ => "ERR unauthorized\n".to_string(),
                }
            }
        };
        wr.write_all(reply.as_bytes()).await?;
    }
    Ok(())
}

// ------------------------------------------------------------------ runner

#[derive(Debug, Clone, Serialize)]
pub struct StepStats {
    pub step: String,
    pub count: usize,
    pub errors: usize,
    pub error_rate: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub slo_p99_ms: Option<f64>,
    pub slo_ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub seconds: f64,
    pub requests: u64,
    pub rps: f64,
    pub peak_users: usize,
    pub steps: Vec<StepStats>,
}

impl RunReport {
    pub fn ok(&self) -> bool {
        self.steps.iter().all(|s| s.slo_ok)
    }
}

/// State shared by every virtual user of a run.
struct Run {
    addr: SocketAddr,
    sc: Scenario,
    target: AtomicUsize,
    end: Instant,
    samples: Mutex<BTreeMap<String, (Vec<f64>, usize)>>,
    total: AtomicU64,
    seed: u64,
}

async fn virtual_user(id: usize, run: Arc<Run>) -> std::io::Result<()> {
    let (sc, end, seed) = (&run.sc, run.end, run.seed);
    let sock = TcpStream::connect(run.addr).await?;
    sock.set_nodelay(true)?;
    let (rd, mut wr) = sock.into_split();
    let mut lines = BufReader::new(rd).lines();
    let mut rng = Rng::new(seed ^ crate::common::mix64(id as u64 + 1));
    let mut local: BTreeMap<String, (Vec<f64>, usize)> = BTreeMap::new();
    let mut token = String::from("none");
    'outer: while Instant::now() < end && id < run.target.load(Ordering::Relaxed) {
        for step in &sc.steps {
            if Instant::now() >= end {
                break 'outer;
            }
            let req = match step.op {
                OpKind::Sleep => {
                    tokio::time::sleep(Duration::from_secs_f64(step.ms / 1000.0)).await;
                    continue;
                }
                OpKind::Login => format!("LOGIN vu{id}\n"),
                OpKind::Inventory => format!("INV {token}\n"),
                OpKind::Score => format!("SCORE {token} {}\n", rng.below(1_000_000)),
            };
            let t = Instant::now();
            wr.write_all(req.as_bytes()).await?;
            let Some(resp) = lines.next_line().await? else {
                break 'outer;
            };
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            run.total.fetch_add(1, Ordering::Relaxed);
            let e = local.entry(step.name.clone()).or_default();
            e.0.push(ms);
            match resp.strip_prefix("OK ") {
                Some(v) if step.op == OpKind::Login => token = v.to_string(),
                Some(_) => {}
                None => e.1 += 1,
            }
        }
    }
    let mut g = run.samples.lock().unwrap_or_else(|e| e.into_inner());
    for (k, (v, errs)) in local {
        let e = g.entry(k).or_default();
        e.0.extend(v);
        e.1 += errs;
    }
    Ok(())
}

/// Ramp virtual users through the stages against `addr`.
pub async fn run(
    addr: SocketAddr,
    sc: Scenario,
    seed: u64,
    time_scale: f64,
) -> std::io::Result<RunReport> {
    let total_s: f64 = sc.stages.iter().map(|s| s.seconds * time_scale).sum();
    let start = Instant::now();
    let stages = sc.stages.clone();
    let steps = sc.steps.clone();
    let slos = sc.slo.clone();
    let run = Arc::new(Run {
        addr,
        sc,
        target: AtomicUsize::new(0),
        end: start + Duration::from_secs_f64(total_s),
        samples: Mutex::new(BTreeMap::new()),
        total: AtomicU64::new(0),
        seed,
    });
    let mut handles: BTreeMap<usize, tokio::task::JoinHandle<std::io::Result<()>>> =
        BTreeMap::new();
    let mut done = vec![];
    let mut peak = 0usize;
    for st in &stages {
        run.target.store(st.users, Ordering::Relaxed);
        peak = peak.max(st.users);
        // Reap finished users, then (re)spawn every id below the new target.
        let finished: Vec<usize> = handles
            .iter()
            .filter(|(_, h)| h.is_finished())
            .map(|(id, _)| *id)
            .collect();
        for id in finished {
            done.push(handles.remove(&id).expect("present"));
        }
        for id in 0..st.users {
            handles
                .entry(id)
                .or_insert_with(|| tokio::spawn(virtual_user(id, run.clone())));
        }
        tokio::time::sleep(Duration::from_secs_f64(st.seconds * time_scale)).await;
    }
    for h in done.into_iter().chain(handles.into_values()) {
        h.await.map_err(std::io::Error::other)??;
    }
    let secs = start.elapsed().as_secs_f64();
    let g = run.samples.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = vec![];
    for step in steps.iter().filter(|s| s.op != OpKind::Sleep) {
        let (mut v, errs) = g.get(&step.name).cloned().unwrap_or_default();
        v.sort_by(f64::total_cmp);
        let slo = slos.get(&step.name);
        let er = if v.is_empty() {
            0.0
        } else {
            errs as f64 / v.len() as f64
        };
        let p99 = percentile(&v, 99.0);
        out.push(StepStats {
            step: step.name.clone(),
            count: v.len(),
            errors: errs,
            error_rate: er,
            p50_ms: percentile(&v, 50.0),
            p95_ms: percentile(&v, 95.0),
            p99_ms: p99,
            slo_p99_ms: slo.map(|s| s.p99_ms),
            slo_ok: slo.is_none_or(|s| !v.is_empty() && p99 <= s.p99_ms && er <= s.max_error_rate),
        });
    }
    let requests = run.total.load(Ordering::Relaxed);
    Ok(RunReport {
        seconds: secs,
        requests,
        rps: requests as f64 / secs,
        peak_users: peak,
        steps: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario(workers: usize) -> Scenario {
        toml::from_str(&format!(
            r#"
            name = "t"
            stages = [{{ users = 4, seconds = 0.2 }}, {{ users = 8, seconds = 0.2 }}]
            [service]
            workers = {workers}
            latency_ms = {{ login = 1.0, inventory = 0.5, score = 0.5 }}
            [[steps]]
            name = "login"
            op = "login"
            [[steps]]
            name = "inv"
            op = "inventory"
            [[steps]]
            name = "play"
            op = "sleep"
            ms = 2.0
            [[steps]]
            name = "score"
            op = "score"
            [slo]
            inv = {{ p99_ms = 250.0 }}
            "#
        ))
        .unwrap()
    }

    #[test]
    fn planner_flags_saturation() {
        let ok = plan(&scenario(16), 0.85);
        assert!(ok.iter().all(|s| !s.saturated));
        let bad = plan(&scenario(1), 0.85);
        assert!(bad.iter().any(|s| s.saturated));
        assert!(
            bad[1].loop_ms > bad[0].loop_ms,
            "queueing stretches the loop"
        );
        assert!(ok[1].requests_per_s > ok[0].requests_per_s);
    }

    #[test]
    fn stub_round_trip_and_slo() {
        let sc = scenario(16);
        sc.validate().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let rep = rt.block_on(async {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            let srv = tokio::spawn(serve_stub(l, sc.service.clone(), 1, Duration::from_secs(3)));
            let r = run(addr, sc, 1, 1.0).await.unwrap();
            srv.abort();
            r
        });
        assert!(rep.requests > 20, "{rep:?}");
        assert!(rep.steps.iter().all(|s| s.errors == 0), "{rep:?}");
        assert!(rep.ok());
    }
}
