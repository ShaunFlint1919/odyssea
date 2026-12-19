//! Shared infrastructure: deterministic RNG, benchmark harness, reports, errors.

use serde::Serialize;
use std::hint::black_box;
use std::time::Instant;

/// Library error type (bins wrap it with anyhow).
#[derive(Debug, thiserror::Error)]
pub enum EngError {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error: {0}")]
    Parse(String),
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, EngError>;

pub fn read_to_string(path: &str) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| EngError::Io {
        path: path.to_string(),
        source,
    })
}

pub fn write_file(path: &str, data: &[u8]) -> Result<()> {
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| EngError::Io {
                path: path.to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, data).map_err(|source| EngError::Io {
        path: path.to_string(),
        source,
    })
}

/// SplitMix64: tiny, fast, statistically solid deterministic generator.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, n) (Lemire multiply-shift; n > 0).
    #[inline]
    pub fn below(&mut self, n: u32) -> u32 {
        (((self.next_u64() >> 32) * n as u64) >> 32) as u32
    }
    /// Uniform f32 in [0, 1).
    #[inline]
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u64 << 24) as f32)
    }
    #[inline]
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
    #[inline]
    pub fn chance(&mut self, p: f32) -> bool {
        self.f32() < p
    }
}

/// Options shared by every benchmarking tool (flattened into each CLI).
#[derive(clap::Args, Debug, Clone, Serialize)]
pub struct BenchOpts {
    /// Number of measured repetitions per benchmark case.
    #[arg(long, default_value_t = 15)]
    pub iters: usize,
    /// Untimed warmup repetitions (also lets buffers reach steady-state capacity).
    #[arg(long, default_value_t = 3)]
    pub warmup: usize,
    /// RNG seed for the generated workload.
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    /// Fail (exit 1) if any case's median ns/op exceeds this value (CI perf gate).
    #[arg(long)]
    pub max_ns_per_op: Option<f64>,
    /// Emit a machine-readable JSON report on stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Sample {
    pub median_ns: f64,
    pub p95_ns: f64,
    pub min_ns: f64,
}

/// Percentile (nearest-rank) of an already-sorted slice.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Runs `f` `warmup` times untimed, then `iters` times timed; each call performs
/// `ops` operations and returns a checksum that is black-boxed. Returns ns/op stats.
pub fn measure<F: FnMut() -> u64>(opts: &BenchOpts, ops: u64, mut f: F) -> Sample {
    for _ in 0..opts.warmup {
        black_box(f());
    }
    let iters = opts.iters.max(1);
    let mut per_op = Vec::with_capacity(iters);
    let ops = ops.max(1) as f64;
    for _ in 0..iters {
        let t = Instant::now();
        black_box(f());
        per_op.push(t.elapsed().as_nanos() as f64 / ops);
    }
    per_op.sort_by(f64::total_cmp);
    Sample {
        median_ns: percentile(&per_op, 50.0),
        p95_ns: percentile(&per_op, 95.0),
        min_ns: per_op[0],
    }
}

#[derive(Debug, Serialize)]
pub struct BenchResult {
    pub name: String,
    pub ops_per_run: u64,
    pub median_ns_per_op: f64,
    pub p95_ns_per_op: f64,
    pub min_ns_per_op: f64,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// A tool's result: benchmark rows, correctness checks and free-form info.
#[derive(Debug, Serialize)]
pub struct Report {
    pub tool: String,
    pub params: serde_json::Value,
    pub benches: Vec<BenchResult>,
    pub checks: Vec<Check>,
    pub info: serde_json::Map<String, serde_json::Value>,
    pub ok: bool,
}

impl Report {
    pub fn new(tool: &str, params: serde_json::Value) -> Self {
        Report {
            tool: tool.into(),
            params,
            benches: Vec::new(),
            checks: Vec::new(),
            info: serde_json::Map::new(),
            ok: true,
        }
    }
    pub fn bench(&mut self, name: &str, ops: u64, s: Sample) {
        self.benches.push(BenchResult {
            name: name.into(),
            ops_per_run: ops,
            median_ns_per_op: s.median_ns,
            p95_ns_per_op: s.p95_ns,
            min_ns_per_op: s.min_ns,
        });
    }
    pub fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        self.checks.push(Check {
            name: name.into(),
            ok,
            detail: detail.into(),
        });
    }
    pub fn info(&mut self, key: &str, v: impl Serialize) {
        self.info.insert(
            key.into(),
            serde_json::to_value(v).unwrap_or(serde_json::Value::Null),
        );
    }
    pub fn median_of(&self, name: &str) -> Option<f64> {
        self.benches
            .iter()
            .find(|b| b.name == name)
            .map(|b| b.median_ns_per_op)
    }
    /// Applies the perf gate, prints the report, and returns the exit code (0/1).
    pub fn finish(mut self, max_ns: Option<f64>, json: bool) -> i32 {
        if let Some(max) = max_ns {
            let worst = self
                .benches
                .iter()
                .max_by(|a, b| a.median_ns_per_op.total_cmp(&b.median_ns_per_op));
            let (ok, detail) = match worst {
                Some(w) => (
                    w.median_ns_per_op <= max,
                    format!(
                        "worst median {:.3} ns/op ({}) vs limit {max}",
                        w.median_ns_per_op, w.name
                    ),
                ),
                None => (true, "no benchmarks ran".into()),
            };
            self.check("perf-gate:max-ns-per-op", ok, detail);
        }
        self.ok = self.checks.iter().all(|c| c.ok);
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&self).expect("report serializes")
            );
        } else {
            self.print_text();
        }
        if self.ok {
            0
        } else {
            1
        }
    }
    fn print_text(&self) {
        println!("== {} ==", self.tool);
        if !self.benches.is_empty() {
            println!(
                "{:<36} {:>14} {:>14} {:>12}",
                "case", "median ns/op", "p95 ns/op", "ops/run"
            );
            for b in &self.benches {
                println!(
                    "{:<36} {:>14.3} {:>14.3} {:>12}",
                    b.name, b.median_ns_per_op, b.p95_ns_per_op, b.ops_per_run
                );
            }
        }
        for (k, v) in &self.info {
            println!("{k}: {v}");
        }
        for c in &self.checks {
            println!(
                "[{}] {}: {}",
                if c.ok { "PASS" } else { "FAIL" },
                c.name,
                c.detail
            );
        }
        println!("result: {}", if self.ok { "OK" } else { "FAILED" });
    }
}

/// Process exit helper for bins: Ok(code) -> code, Err -> message + exit 2.
pub fn exit_with(r: anyhow::Result<i32>) -> ! {
    match r {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(2)
        }
    }
}

/// Order-sensitive 64-bit mixing used for result checksums.
#[inline]
pub fn mix(h: u64, v: u64) -> u64 {
    (h ^ v)
        .wrapping_mul(0x0000_0100_0000_01B3)
        .rotate_left(29)
        .wrapping_add(0x9E37_79B9)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
            let x = a.below(10);
            b.below(10);
            assert!(x < 10);
            let f = a.f32();
            b.f32();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn percentile_nearest_rank() {
        let v = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        assert_eq!(percentile(&v, 50.0), 5.0);
        assert_eq!(percentile(&v, 95.0), 10.0);
        assert_eq!(percentile(&[3.0], 95.0), 3.0);
    }

    #[test]
    fn gate_fails_when_exceeded() {
        let mut r = Report::new("t", serde_json::Value::Null);
        r.bench(
            "x",
            1,
            Sample {
                median_ns: 10.0,
                p95_ns: 11.0,
                min_ns: 9.0,
            },
        );
        assert_eq!(r.finish(Some(0.001), true), 1);
    }
}
