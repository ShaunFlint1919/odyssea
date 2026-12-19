//! Clock-sync and jitter-buffer simulator. A client estimates the server clock
//! with NTP-style four-timestamp pings filtered by minimum delay, then plays
//! out server snapshots through fixed and adaptive jitter buffers. Reports
//! offset error and added latency vs late-packet rate per link profile.

use crate::common::{percentile, LinkProfile, Rng, SimLink};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct ClockConfig {
    pub duration_s: f64,
    pub snapshot_rate: f64,
    pub ping_interval_ms: f64,
    /// True offset of the server clock relative to the client (ms).
    pub true_offset_ms: f64,
    /// Server clock drift relative to the client in parts per million.
    pub drift_ppm: f64,
    /// Fixed jitter buffers to compare, in snapshot intervals.
    pub fixed_buffers: Vec<u32>,
    /// Target late-packet rate for the adaptive buffer.
    pub target_late: f64,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BufferResult {
    pub name: String,
    pub avg_added_latency_ms: f64,
    pub late_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileReport {
    pub profile: String,
    pub pings: usize,
    pub offset_error_p50_ms: f64,
    pub offset_error_p95_ms: f64,
    pub buffers: Vec<BufferResult>,
    pub adaptive_late_rate: f64,
    pub adaptive_latency_ms: f64,
}

/// NTP-style estimator with a min-delay clock filter and EMA smoothing.
#[derive(Debug, Clone)]
pub struct OffsetEstimator {
    window: [(f64, f64); 8],
    len: usize,
    next: usize,
    pub estimate: Option<f64>,
}

impl Default for OffsetEstimator {
    fn default() -> Self {
        OffsetEstimator {
            window: [(0.0, 0.0); 8],
            len: 0,
            next: 0,
            estimate: None,
        }
    }
}

impl OffsetEstimator {
    /// t0 client send, t1 server recv, t2 server send, t3 client recv.
    pub fn add_sample(&mut self, t0: f64, t1: f64, t2: f64, t3: f64) {
        let offset = ((t1 - t0) + (t2 - t3)) / 2.0;
        let delay = (t3 - t0) - (t2 - t1);
        self.window[self.next] = (delay, offset);
        self.next = (self.next + 1) % self.window.len();
        self.len = (self.len + 1).min(self.window.len());
        let best = self.window[..self.len]
            .iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|s| s.1)
            .unwrap_or(offset);
        self.estimate = Some(match self.estimate {
            None => best,
            Some(e) => e + 0.25 * (best - e),
        });
    }
}

/// Server clock as a function of client (true) time.
fn server_time(cfg: &ClockConfig, client_ms: f64) -> f64 {
    client_ms + cfg.true_offset_ms + client_ms * cfg.drift_ppm * 1e-6
}

#[derive(Clone, Copy)]
struct Arrival {
    /// Server timestamp of the snapshot.
    sent_server: f64,
    /// Client local arrival time.
    arrive_client: f64,
}

pub fn simulate(name: &str, link: LinkProfile, cfg: &ClockConfig) -> ProfileReport {
    let mut rng = Rng::new(cfg.seed);
    let mut up = SimLink::new(link, rng.next_u64());
    let mut down = SimLink::new(link, rng.next_u64());
    let mut est = OffsetEstimator::default();
    let end = cfg.duration_s * 1000.0;
    let mut errs: Vec<f64> = Vec::with_capacity((end / cfg.ping_interval_ms) as usize + 1);
    // --- clock sync phase interleaved with snapshot stream ---
    let snap_dt = 1000.0 / cfg.snapshot_rate;
    let n_snaps = (end / snap_dt) as usize;
    let mut arrivals: Vec<Arrival> = Vec::with_capacity(n_snaps);
    // offset estimate valid at each snapshot arrival
    let mut est_at_arrival: Vec<f64> = Vec::with_capacity(n_snaps);
    // pre-generate ping exchanges as (client recv time, sample) events
    let mut ping_events: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut t = 0.0;
    while t < end {
        if let Some(a1) = up.transit(t) {
            let t1 = server_time(cfg, a1);
            let t2 = t1 + rng.uniform(0.1, 0.5); // server processing
            let back_client_send = a1 + (t2 - t1);
            if let Some(a3) = down.transit(back_client_send) {
                ping_events.push((t, t1, t2, a3));
            }
        }
        t += cfg.ping_interval_ms;
    }
    ping_events.sort_by(|a, b| a.3.total_cmp(&b.3));
    for i in 0..n_snaps {
        let send_client = i as f64 * snap_dt - cfg.true_offset_ms; // server sends on its own grid
        if send_client < 0.0 {
            continue;
        }
        if let Some(a) = down.transit(send_client) {
            arrivals.push(Arrival {
                sent_server: server_time(cfg, send_client),
                arrive_client: a,
            });
        }
    }
    arrivals.sort_by(|a, b| a.arrive_client.total_cmp(&b.arrive_client));
    let mut pi = 0;
    for a in &arrivals {
        while pi < ping_events.len() && ping_events[pi].3 <= a.arrive_client {
            let (t0, t1, t2, t3) = ping_events[pi];
            est.add_sample(t0, t1, t2, t3);
            let true_off = server_time(cfg, t3) - t3;
            if let Some(e) = est.estimate {
                if t3 > 2000.0 {
                    errs.push((e - true_off).abs());
                }
            }
            pi += 1;
        }
        est_at_arrival.push(est.estimate.unwrap_or(0.0));
    }
    let pings = ping_events.len();
    let e50 = percentile(&mut errs.clone(), 50.0);
    let e95 = percentile(&mut errs, 95.0);

    // ideal latency floor: base one-way latency
    let floor = link.latency_ms;
    let mut buffers = Vec::new();
    for &k in &cfg.fixed_buffers {
        let delay = floor + f64::from(k) * snap_dt;
        let (lat, late) = play(&arrivals, &est_at_arrival, |_, _| delay, floor);
        buffers.push(BufferResult {
            name: format!("fixed-{k}"),
            avg_added_latency_ms: lat,
            late_rate: late,
        });
    }
    // adaptive: track transit samples, aim at the (1 - target_late) quantile
    // The window is also kept sorted (by total order), so the quantile is a
    // direct index instead of a copy + sort of the window per packet; the
    // value at a rank of a sorted multiset is the same either way.
    let mut window = [0.0f64; 128];
    let mut sorted: Vec<f64> = Vec::with_capacity(window.len());
    let mut wnext = 0usize;
    let mut cur = floor + 2.0 * snap_dt;
    let q = (1.0 - cfg.target_late * 0.5).clamp(0.5, 1.0) * 100.0;
    let (alat, alate) = play(
        &arrivals,
        &est_at_arrival,
        |transit, _| {
            let d = cur;
            if sorted.len() == window.len() {
                let old = window[wnext];
                let at = sorted.partition_point(|v| v.total_cmp(&old).is_lt());
                sorted.remove(at);
            }
            window[wnext] = transit;
            wnext = (wnext + 1) % window.len();
            let at = sorted.partition_point(|v| v.total_cmp(&transit).is_le());
            sorted.insert(at, transit);
            let wlen = sorted.len();
            let rank = (q / 100.0 * (wlen - 1) as f64).round() as usize;
            let target = sorted[rank.min(wlen - 1)] + 1.0;
            cur = if target > cur {
                target
            } else {
                cur - (cur - target).min(0.5)
            };
            d
        },
        floor,
    );
    buffers.push(BufferResult {
        name: "adaptive".into(),
        avg_added_latency_ms: alat,
        late_rate: alate,
    });
    ProfileReport {
        profile: name.to_string(),
        pings,
        offset_error_p50_ms: e50,
        offset_error_p95_ms: e95,
        buffers,
        adaptive_late_rate: alate,
        adaptive_latency_ms: alat,
    }
}

/// Play out arrivals with a playout delay policy. `policy(transit, idx)`
/// returns the playout delay (ms after the snapshot's server timestamp,
/// converted with the client's offset estimate) used for that packet.
fn play<F: FnMut(f64, usize) -> f64>(
    arrivals: &[Arrival],
    est: &[f64],
    mut policy: F,
    floor: f64,
) -> (f64, f64) {
    let mut late = 0usize;
    let mut added = 0.0;
    let mut n = 0usize;
    for (i, a) in arrivals.iter().enumerate() {
        let off = est[i];
        let sent_local = a.sent_server - off;
        let transit = a.arrive_client - sent_local;
        let delay = policy(transit, i);
        let playout = sent_local + delay;
        if a.arrive_client > playout {
            late += 1;
        }
        added += (delay - floor).max(0.0);
        n += 1;
    }
    if n == 0 {
        return (0.0, 0.0);
    }
    (added / n as f64, late as f64 / n as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ClockConfig {
        ClockConfig {
            duration_s: 60.0,
            snapshot_rate: 20.0,
            ping_interval_ms: 500.0,
            true_offset_ms: 12_345.0,
            drift_ppm: 50.0,
            fixed_buffers: vec![0, 1, 2],
            target_late: 0.02,
            seed: 5,
        }
    }

    #[test]
    fn estimator_exact_on_symmetric_link() {
        let mut e = OffsetEstimator::default();
        // offset 100, 10 ms each way, 1 ms processing
        e.add_sample(0.0, 110.0, 111.0, 21.0);
        assert!((e.estimate.unwrap() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn lan_offset_error_small_and_adaptive_reasonable() {
        let r = simulate("lan", LinkProfile::named("lan").unwrap(), &cfg());
        assert!(r.offset_error_p95_ms < 1.0, "{}", r.offset_error_p95_ms);
        let w = simulate("wifi", LinkProfile::named("wifi").unwrap(), &cfg());
        assert!(w.adaptive_late_rate < 0.06, "{}", w.adaptive_late_rate);
        let fixed0 = &w.buffers[0];
        assert!(fixed0.late_rate > w.adaptive_late_rate);
    }
}
