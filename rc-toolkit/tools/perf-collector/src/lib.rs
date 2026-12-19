//! Frame-time & memory telemetry analysis.
//!
//! Streaming-friendly: [`Analyzer::push`] is O(window) per frame with a small
//! sorted rolling window for spike detection; percentile math happens once at
//! [`Analyzer::finish`].

use rc_core::rng::Rng;
use rc_proto::perf::{PerfSample, PoolStat};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct AnalyzeConfig {
    /// Frame budget, ms (16.67 = 60 fps).
    pub budget_ms: f64,
    /// A frame is a spike if > factor × rolling median…
    pub spike_factor: f64,
    /// …and at least this many ms over it (ignores noise on tiny frames).
    pub spike_min_excess_ms: f64,
    pub window: usize,
    pub max_spikes_listed: usize,
}

impl Default for AnalyzeConfig {
    fn default() -> Self {
        AnalyzeConfig {
            budget_ms: 1000.0 / 60.0,
            spike_factor: 2.0,
            spike_min_excess_ms: 4.0,
            window: 61,
            max_spikes_listed: 15,
        }
    }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Spike {
    pub frame: u64,
    pub t_ms: f64,
    pub frame_ms: f32,
    pub median_ms: f32,
    pub dominant: &'static str,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct PoolReport {
    pub pool: String,
    pub cap: u32,
    pub peak_used: u32,
    pub exhausted_frames: u64,
    pub first_exhausted_frame: Option<u64>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct TierChange {
    pub frame: u64,
    pub t_ms: f64,
    pub from: u8,
    pub to: u8,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct StageAvg {
    pub physics_ms: f64,
    pub render_ms: f64,
    pub net_ms: f64,
    pub other_ms: f64,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Summary {
    pub session: String,
    pub frames: u64,
    pub duration_s: f64,
    pub avg_fps: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    /// Average fps over the slowest 1% / 0.1% of frames.
    pub low_1pct_fps: f64,
    pub low_01pct_fps: f64,
    pub over_budget_pct: f64,
    pub stages: StageAvg,
    pub spike_count: u64,
    pub spikes: Vec<Spike>,
    pub pools: Vec<PoolReport>,
    pub tier_changes: Vec<TierChange>,
    pub peak_mem_mb: Option<f32>,
    pub bad_lines: u64,
}

pub struct Analyzer {
    cfg: AnalyzeConfig,
    session: String,
    frames: Vec<f32>,
    window_fifo: std::collections::VecDeque<f32>,
    window_sorted: Vec<f32>,
    sums: [f64; 4],
    first_t: Option<f64>,
    last_t: f64,
    spike_count: u64,
    spikes: Vec<Spike>,
    pools: BTreeMap<String, PoolReport>,
    tiers: Vec<TierChange>,
    last_tier: Option<u8>,
    peak_mem: Option<f32>,
    pub bad_lines: u64,
}

impl Analyzer {
    pub fn new(cfg: AnalyzeConfig, session: impl Into<String>) -> Self {
        Analyzer {
            window_fifo: std::collections::VecDeque::with_capacity(cfg.window + 1),
            window_sorted: Vec::with_capacity(cfg.window + 1),
            cfg,
            session: session.into(),
            frames: Vec::with_capacity(1 << 14),
            sums: [0.0; 4],
            first_t: None,
            last_t: 0.0,
            spike_count: 0,
            spikes: Vec::new(),
            pools: BTreeMap::new(),
            tiers: Vec::new(),
            last_tier: None,
            peak_mem: None,
            bad_lines: 0,
        }
    }

    fn median(&self) -> Option<f32> {
        let n = self.window_sorted.len();
        (n >= 8).then(|| self.window_sorted[n / 2])
    }

    pub fn push(&mut self, s: &PerfSample) {
        if !s.frame_ms.is_finite() || s.frame_ms < 0.0 {
            self.bad_lines += 1;
            return;
        }
        if self.session.is_empty() {
            self.session = s.session.clone();
        }
        self.first_t.get_or_insert(s.t_ms);
        self.last_t = s.t_ms;
        let fm = s.frame_ms;
        self.frames.push(fm);
        let other = (fm - s.physics_ms - s.render_ms - s.net_ms).max(0.0);
        for (acc, v) in self
            .sums
            .iter_mut()
            .zip([s.physics_ms, s.render_ms, s.net_ms, other])
        {
            *acc += v as f64;
        }
        if let Some(med) = self.median() {
            if fm as f64 > med as f64 * self.cfg.spike_factor
                && (fm - med) as f64 >= self.cfg.spike_min_excess_ms
            {
                self.spike_count += 1;
                let dominant = [
                    ("physics", s.physics_ms),
                    ("render", s.render_ms),
                    ("net", s.net_ms),
                    ("other", other),
                ]
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|x| x.0)
                .unwrap_or("other");
                self.spikes.push(Spike {
                    frame: s.frame,
                    t_ms: s.t_ms,
                    frame_ms: fm,
                    median_ms: med,
                    dominant,
                });
            }
        }
        // Rolling window (sorted insert/remove: O(w), w≈61).
        self.window_fifo.push_back(fm);
        let pos = self.window_sorted.partition_point(|v| *v < fm);
        self.window_sorted.insert(pos, fm);
        if self.window_fifo.len() > self.cfg.window {
            let old = self.window_fifo.pop_front().expect("non-empty");
            if let Some(i) = self.window_sorted.iter().position(|v| *v == old) {
                self.window_sorted.remove(i);
            }
        }
        for (name, PoolStat { used, cap }) in &s.pools {
            let r = self
                .pools
                .entry(name.clone())
                .or_insert_with(|| PoolReport {
                    pool: name.clone(),
                    cap: *cap,
                    peak_used: 0,
                    exhausted_frames: 0,
                    first_exhausted_frame: None,
                });
            r.cap = r.cap.max(*cap);
            r.peak_used = r.peak_used.max(*used);
            if *cap > 0 && used >= cap {
                r.exhausted_frames += 1;
                r.first_exhausted_frame.get_or_insert(s.frame);
            }
        }
        if let Some(prev) = self.last_tier {
            if prev != s.quality_tier {
                self.tiers.push(TierChange {
                    frame: s.frame,
                    t_ms: s.t_ms,
                    from: prev,
                    to: s.quality_tier,
                });
            }
        }
        self.last_tier = Some(s.quality_tier);
        if let Some(m) = s.mem_mb {
            self.peak_mem = Some(self.peak_mem.map_or(m, |p| p.max(m)));
        }
    }

    pub fn finish(mut self) -> Summary {
        let n = self.frames.len();
        let total_ms: f64 = self.frames.iter().map(|v| *v as f64).sum();
        self.frames.sort_by(|a, b| b.total_cmp(a)); // slowest first
        let pct = |q: f64| -> f64 {
            if n == 0 {
                return 0.0;
            }
            // frames sorted descending → percentile q from the top
            self.frames[(((n - 1) as f64) * (1.0 - q)).round() as usize] as f64
        };
        let low = |frac: f64| -> f64 {
            if n == 0 {
                return 0.0;
            }
            let k = ((n as f64 * frac).ceil() as usize).max(1);
            let mean = self.frames[..k].iter().map(|v| *v as f64).sum::<f64>() / k as f64;
            if mean > 0.0 {
                1000.0 / mean
            } else {
                0.0
            }
        };
        let over = self
            .frames
            .iter()
            .filter(|v| **v as f64 > self.cfg.budget_ms)
            .count();
        let nf = n.max(1) as f64;
        // Keep the worst spikes, then present them chronologically.
        self.spikes
            .sort_by(|a, b| b.frame_ms.total_cmp(&a.frame_ms));
        self.spikes.truncate(self.cfg.max_spikes_listed);
        self.spikes.sort_by_key(|s| s.frame);
        let mut pools: Vec<PoolReport> = self.pools.into_values().collect();
        pools.sort_by(|a, b| {
            b.exhausted_frames
                .cmp(&a.exhausted_frames)
                .then(a.pool.cmp(&b.pool))
        });
        Summary {
            session: self.session,
            frames: n as u64,
            duration_s: (self.last_t - self.first_t.unwrap_or(0.0)) / 1000.0,
            avg_fps: if total_ms > 0.0 {
                n as f64 * 1000.0 / total_ms
            } else {
                0.0
            },
            p50_ms: pct(0.50),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            max_ms: self.frames.first().copied().unwrap_or(0.0) as f64,
            low_1pct_fps: low(0.01),
            low_01pct_fps: low(0.001),
            over_budget_pct: over as f64 / nf * 100.0,
            stages: StageAvg {
                physics_ms: self.sums[0] / nf,
                render_ms: self.sums[1] / nf,
                net_ms: self.sums[2] / nf,
                other_ms: self.sums[3] / nf,
            },
            spike_count: self.spike_count,
            spikes: self.spikes,
            pools,
            tier_changes: self.tiers,
            peak_mem_mb: self.peak_mem,
            bad_lines: self.bad_lines,
        }
    }
}

/// Parses JSON Lines, grouping by `session` (files may interleave clients).
pub fn analyze_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    cfg: &AnalyzeConfig,
    default_session: &str,
) -> Vec<Summary> {
    let mut by: BTreeMap<String, Analyzer> = BTreeMap::new();
    let mut bad = 0u64;
    for line in lines {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match serde_json::from_str::<PerfSample>(line) {
            Ok(s) => {
                let key = if s.session.is_empty() {
                    default_session.to_string()
                } else {
                    s.session.clone()
                };
                by.entry(key.clone())
                    .or_insert_with(|| Analyzer::new(cfg.clone(), key))
                    .push(&s);
            }
            Err(_) => bad += 1,
        }
    }
    let mut out: Vec<Summary> = by.into_values().map(Analyzer::finish).collect();
    if let Some(first) = out.first_mut() {
        first.bad_lines += bad;
    }
    out
}

/// Synthetic session for fixtures/demos: mid-range device at 60 fps with GC
/// hitches, a particle-pool exhaustion burst and a dynamic-resolution drop.
pub fn synth(session: &str, frames: u64, seed: u64) -> Vec<PerfSample> {
    let mut rng = Rng::new(seed);
    let mut t = 0.0;
    let mut tier = 3u8;
    let mut out = Vec::with_capacity(frames as usize);
    for f in 0..frames {
        let phase = f as f64 / frames.max(1) as f64;
        let heavy = (0.45..0.6).contains(&phase); // big pile-up on screen
        let physics = rng.gauss(1.6, 0.15).max(0.5) as f32;
        let net = rng.gauss(0.4, 0.1).max(0.05) as f32;
        let mut render = rng.gauss(if heavy { 13.5 } else { 9.0 }, 0.8).max(3.0) as f32;
        if heavy && tier > 1 && f % 240 == 0 {
            tier -= 1;
        }
        if !heavy && tier < 3 && f % 600 == 0 {
            tier += 1;
        }
        render *= 1.0 - (3 - tier) as f32 * 0.12;
        let mut frame = physics + net + render + rng.gauss(1.2, 0.2).max(0.2) as f32;
        if rng.chance(0.004) {
            frame += rng.range_f64(18.0, 45.0) as f32; // GC / shader compile hitch
        }
        let particles = if heavy {
            (900.0 + rng.range_f64(0.0, 200.0)) as u32
        } else {
            (300.0 + rng.range_f64(0.0, 150.0)) as u32
        };
        let mut pools = BTreeMap::new();
        pools.insert(
            "particles".to_string(),
            PoolStat {
                used: particles.min(1024),
                cap: 1024,
            },
        );
        pools.insert(
            "skid_marks".to_string(),
            PoolStat {
                used: ((f % 600) as u32 / 2).min(256),
                cap: 256,
            },
        );
        pools.insert(
            "audio_voices".to_string(),
            PoolStat {
                used: 12 + rng.below(8) as u32,
                cap: 32,
            },
        );
        out.push(PerfSample {
            session: session.to_string(),
            frame: f,
            t_ms: t,
            frame_ms: frame,
            physics_ms: physics,
            render_ms: render,
            net_ms: net,
            pools,
            quality_tier: tier,
            mem_mb: Some(310.0 + (phase * 40.0) as f32 + if heavy { 25.0 } else { 0.0 }),
        });
        t += frame as f64;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_session_detects_problems() {
        let samples = synth("dev", 6000, 7);
        let mut a = Analyzer::new(AnalyzeConfig::default(), "dev");
        for s in &samples {
            a.push(s);
        }
        let sum = a.finish();
        assert_eq!(sum.frames, 6000);
        assert!(
            sum.avg_fps > 50.0 && sum.avg_fps < 90.0,
            "fps {}",
            sum.avg_fps
        );
        assert!(sum.low_1pct_fps < sum.avg_fps);
        assert!(sum.low_01pct_fps <= sum.low_1pct_fps);
        assert!(sum.spike_count > 5);
        assert!(sum
            .pools
            .iter()
            .any(|p| p.pool == "particles" && p.exhausted_frames > 0));
        assert!(sum
            .pools
            .iter()
            .any(|p| p.pool == "skid_marks" && p.exhausted_frames > 0));
        assert!(!sum.tier_changes.is_empty());
    }

    #[test]
    fn percentiles_on_known_data() {
        let mut a = Analyzer::new(AnalyzeConfig::default(), "k");
        for i in 0..100u64 {
            a.push(&PerfSample {
                frame: i,
                t_ms: i as f64 * 10.0,
                frame_ms: (i + 1) as f32,
                ..Default::default()
            });
        }
        let s = a.finish();
        assert_eq!(s.max_ms, 100.0);
        assert_eq!(s.low_1pct_fps, 10.0); // slowest frame is 100 ms
        assert!((s.p50_ms - 50.0).abs() <= 1.0);
    }
}
