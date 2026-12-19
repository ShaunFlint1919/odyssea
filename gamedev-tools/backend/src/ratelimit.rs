//! Rate limiting: token bucket / fixed window / sliding window algorithms on a
//! virtual clock, plus a real loopback API gateway (line protocol over TCP) and
//! a closed-loop load generator.
//!
//! Protocol (one request per line): `REQ <key>` → `OK <remaining>` or
//! `RL <retry_after_ms>`; `PING` → `PONG`.

use crate::common::{fnv1a, invalid, percentile, Result};
use crate::rng::{Rng, Zipf};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Classic token bucket on an explicit microsecond clock.
#[derive(Debug, Clone, Copy)]
pub struct TokenBucket {
    tokens: f64,
    last_us: u64,
}

impl TokenBucket {
    pub fn new(burst: f64, now_us: u64) -> Self {
        TokenBucket {
            tokens: burst,
            last_us: now_us,
        }
    }
    /// Take one token. `Ok(remaining)` or `Err(retry_after_us)`.
    pub fn take(&mut self, now_us: u64, rate: f64, burst: f64) -> std::result::Result<u64, u64> {
        let dt = now_us.saturating_sub(self.last_us) as f64 / 1e6;
        self.tokens = (self.tokens + dt * rate).min(burst);
        self.last_us = self.last_us.max(now_us);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(self.tokens as u64)
        } else {
            Err((((1.0 - self.tokens) / rate) * 1e6).ceil() as u64)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
pub enum Algo {
    TokenBucket,
    FixedWindow,
    SlidingLog,
}

/// Per-key limiter state for the offline comparison.
enum Limiter {
    Bucket(TokenBucket),
    Fixed { window: u64, count: u64 },
    Log(VecDeque<u64>),
}

impl Limiter {
    fn allow(&mut self, now: u64, rate: f64, burst: f64) -> bool {
        match self {
            Limiter::Bucket(b) => b.take(now, rate, burst).is_ok(),
            Limiter::Fixed { window, count } => {
                let w = now / 1_000_000;
                if w != *window {
                    *window = w;
                    *count = 0;
                }
                *count += 1;
                *count as f64 <= rate
            }
            Limiter::Log(q) => {
                while q.front().is_some_and(|&t| t + 1_000_000 <= now) {
                    q.pop_front();
                }
                if (q.len() as f64) < rate {
                    q.push_back(now);
                    true
                } else {
                    false
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SimReport {
    pub algo: Algo,
    pub requests: u64,
    pub accepted: u64,
    /// Worst accepted count in any sliding 1 s window, over all keys.
    pub worst_window: u64,
    /// Bound a well-behaved limiter must respect in any 1 s window.
    pub bound: f64,
    pub violations: u64,
}

/// Offline comparison on a virtual clock: bursty Poisson arrivals per key.
pub fn simulate(
    algo: Algo,
    keys: usize,
    seconds: u64,
    arrival_rate: f64,
    rate: f64,
    burst: f64,
    seed: u64,
) -> Result<SimReport> {
    if keys == 0 || rate <= 0.0 || burst < 1.0 || arrival_rate <= 0.0 {
        return Err(invalid(
            "keys, rate, arrival rate must be > 0 and burst >= 1",
        ));
    }
    let mut rng = Rng::new(seed);
    let horizon = seconds * 1_000_000;
    let bound = match algo {
        Algo::TokenBucket => burst + rate,
        _ => rate,
    };
    let mut r = SimReport {
        algo,
        requests: 0,
        accepted: 0,
        worst_window: 0,
        bound,
        violations: 0,
    };
    for _ in 0..keys {
        let mut lim = match algo {
            Algo::TokenBucket => Limiter::Bucket(TokenBucket::new(burst, 0)),
            Algo::FixedWindow => Limiter::Fixed {
                window: 0,
                count: 0,
            },
            Algo::SlidingLog => Limiter::Log(VecDeque::new()),
        };
        let mut t = 0f64;
        let mut accepted: VecDeque<u64> = VecDeque::new();
        loop {
            // Bursty: every arrival has a 10% chance to bring a burst of 20.
            t += rng.exp(1e6 / arrival_rate);
            if t as u64 >= horizon {
                break;
            }
            let n = if rng.chance(0.1) { 20 } else { 1 };
            for _ in 0..n {
                let now = t as u64;
                r.requests += 1;
                if lim.allow(now, rate, burst) {
                    r.accepted += 1;
                    accepted.push_back(now);
                    while accepted.front().is_some_and(|&a| a + 1_000_000 <= now) {
                        accepted.pop_front();
                    }
                    let w = accepted.len() as u64;
                    r.worst_window = r.worst_window.max(w);
                    if w as f64 > bound + 1e-9 {
                        r.violations += 1;
                    }
                }
            }
        }
    }
    Ok(r)
}

// ------------------------------------------------------------------ real server

const SHARDS: usize = 16;

/// Sharded per-key buckets shared by connection tasks.
pub struct Gateway {
    shards: Vec<Mutex<HashMap<String, TokenBucket>>>,
    start: Instant,
    pub rate: f64,
    pub burst: f64,
    pub accepted: AtomicU64,
    pub rejected: AtomicU64,
}

impl Gateway {
    pub fn new(rate: f64, burst: f64) -> Self {
        Gateway {
            shards: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            start: Instant::now(),
            rate,
            burst,
            accepted: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
        }
    }
    pub fn check(&self, key: &str) -> std::result::Result<u64, u64> {
        let now = self.start.elapsed().as_micros() as u64;
        let shard = &self.shards[(fnv1a(key.as_bytes()) as usize) % SHARDS];
        let mut map = shard.lock().unwrap_or_else(|e| e.into_inner());
        let b = map
            .entry(key.to_string())
            .or_insert_with(|| TokenBucket::new(self.burst, now));
        let r = b.take(now, self.rate, self.burst);
        if r.is_ok() {
            self.accepted.fetch_add(1, Ordering::Relaxed);
        } else {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        r
    }
    pub fn elapsed(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
}

/// Serve until `duration` elapses. Binds 127.0.0.1 only.
pub async fn serve(
    listener: TcpListener,
    gw: Arc<Gateway>,
    duration: Duration,
) -> std::io::Result<()> {
    let deadline = tokio::time::sleep(duration);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => return Ok(()),
            acc = listener.accept() => {
                let (sock, _) = acc?;
                sock.set_nodelay(true)?;
                let gw = gw.clone();
                tokio::spawn(async move {
                    let _ = handle(sock, gw).await;
                });
            }
        }
    }
}

async fn handle(sock: TcpStream, gw: Arc<Gateway>) -> std::io::Result<()> {
    let (rd, mut wr) = sock.into_split();
    let mut lines = BufReader::new(rd).lines();
    let mut out = String::with_capacity(32);
    while let Some(line) = lines.next_line().await? {
        out.clear();
        let mut parts = line.split_ascii_whitespace();
        match (parts.next(), parts.next()) {
            (Some("REQ"), Some(key)) => match gw.check(key) {
                Ok(rem) => out.push_str(&format!("OK {rem}\n")),
                Err(us) => out.push_str(&format!("RL {}\n", us.div_ceil(1000))),
            },
            (Some("PING"), None) => out.push_str("PONG\n"),
            _ => out.push_str("ERR bad request\n"),
        }
        wr.write_all(out.as_bytes()).await?;
    }
    Ok(())
}

pub async fn bind_loopback(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", port)).await
}

#[derive(Debug, Clone, Serialize)]
pub struct LoadReport {
    pub requests: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub errors: u64,
    pub seconds: f64,
    pub rps: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub max_us: f64,
    /// Highest accepted count of any key.
    pub max_key_accepted: u64,
    /// burst + rate * elapsed: no key may exceed this.
    pub key_bound: f64,
    pub bound_violations: u64,
}

/// Closed-loop load: `conns` connections, each sending sequential requests
/// with Zipf-skewed keys until `duration` elapses.
pub async fn load(
    addr: SocketAddr,
    conns: usize,
    keys: usize,
    duration: Duration,
    seed: u64,
    rate: f64,
    burst: f64,
) -> std::io::Result<LoadReport> {
    let start = Instant::now();
    let zipf = Arc::new(Zipf::new(keys.max(1), 1.1));
    let mut root = Rng::new(seed);
    let mut tasks = vec![];
    for c in 0..conns {
        let mut rng = root.fork(c as u64);
        let zipf = zipf.clone();
        tasks.push(tokio::spawn(async move {
            let sock = TcpStream::connect(addr).await?;
            sock.set_nodelay(true)?;
            let (rd, mut wr) = sock.into_split();
            let mut lines = BufReader::new(rd).lines();
            let mut lat = Vec::new();
            let mut acc: HashMap<usize, u64> = HashMap::new();
            let (mut rej, mut err) = (0u64, 0u64);
            while start.elapsed() < duration {
                let k = zipf.sample(&mut rng);
                let t = Instant::now();
                wr.write_all(format!("REQ key{k}\n").as_bytes()).await?;
                let Some(resp) = lines.next_line().await? else {
                    break;
                };
                lat.push(t.elapsed().as_secs_f64() * 1e6);
                if resp.starts_with("OK") {
                    *acc.entry(k).or_default() += 1;
                } else if resp.starts_with("RL") {
                    rej += 1;
                } else {
                    err += 1;
                }
            }
            Ok::<_, std::io::Error>((lat, acc, rej, err))
        }));
    }
    let mut lat = Vec::new();
    let mut acc: HashMap<usize, u64> = HashMap::new();
    let (mut rej, mut err) = (0, 0);
    for t in tasks {
        let (l, a, r, e) = t.await.map_err(std::io::Error::other)??;
        lat.extend(l);
        for (k, v) in a {
            *acc.entry(k).or_default() += v;
        }
        rej += r;
        err += e;
    }
    let secs = start.elapsed().as_secs_f64();
    lat.sort_by(f64::total_cmp);
    let accepted: u64 = acc.values().sum();
    let max_key = acc.values().copied().max().unwrap_or(0);
    let bound = burst + rate * secs;
    let violations = acc.values().filter(|&&v| v as f64 > bound + 1.0).count() as u64;
    Ok(LoadReport {
        requests: lat.len() as u64,
        accepted,
        rejected: rej,
        errors: err,
        seconds: secs,
        rps: lat.len() as f64 / secs,
        p50_us: percentile(&lat, 50.0),
        p99_us: percentile(&lat, 99.0),
        max_us: lat.last().copied().unwrap_or(0.0),
        max_key_accepted: max_key,
        key_bound: bound,
        bound_violations: violations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_refills_and_caps() {
        let mut b = TokenBucket::new(2.0, 0);
        assert!(b.take(0, 1.0, 2.0).is_ok());
        assert!(b.take(0, 1.0, 2.0).is_ok());
        let retry = b.take(0, 1.0, 2.0).unwrap_err();
        assert_eq!(retry, 1_000_000);
        assert!(b.take(1_000_000, 1.0, 2.0).is_ok());
        // Long idle never exceeds burst.
        let mut ok = 0;
        while b.take(100_000_000, 1.0, 2.0).is_ok() {
            ok += 1;
        }
        assert_eq!(ok, 2);
    }

    #[test]
    fn fixed_window_bursts_past_limit_but_bucket_does_not() {
        let fw = simulate(Algo::FixedWindow, 20, 30, 40.0, 10.0, 10.0, 5).unwrap();
        assert!(fw.worst_window > 10, "boundary burst: {}", fw.worst_window);
        assert!(fw.violations > 0);
        let tb = simulate(Algo::TokenBucket, 20, 30, 40.0, 10.0, 10.0, 5).unwrap();
        assert_eq!(tb.violations, 0);
        let sl = simulate(Algo::SlidingLog, 20, 30, 40.0, 10.0, 10.0, 5).unwrap();
        assert_eq!(sl.violations, 0);
    }

    #[test]
    fn loopback_gateway_limits() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let l = bind_loopback(0).await.unwrap();
            let addr = l.local_addr().unwrap();
            let gw = Arc::new(Gateway::new(50.0, 20.0));
            let srv = tokio::spawn(serve(l, gw.clone(), Duration::from_millis(600)));
            let r = load(addr, 2, 3, Duration::from_millis(300), 1, 50.0, 20.0)
                .await
                .unwrap();
            assert!(r.requests > 0 && r.rejected > 0);
            assert_eq!(r.bound_violations, 0);
            srv.await.unwrap().unwrap();
        });
    }
}
