//! Shared building blocks: the crate error type, file loading, a seeded RNG,
//! small math helpers and the CLI exit-code convention used by every binary.

use serde::de::DeserializeOwned;
use std::path::Path;

/// Errors produced by the library. Binaries wrap these with `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum EspError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {context}: {msg}")]
    Parse { context: String, msg: String },
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, EspError>;

/// Shorthand for [`EspError::Invalid`].
pub fn invalid(msg: impl Into<String>) -> EspError {
    EspError::Invalid(msg.into())
}

/// Reads a whole file, mapping the IO error to [`EspError::Io`].
pub fn read_file(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| EspError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Loads JSON or TOML (chosen by extension; anything but `.toml` is JSON).
pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_file(path)?;
    let ctx = path.display().to_string();
    if path.extension().is_some_and(|e| e == "toml") {
        toml::from_str(&text).map_err(|e| EspError::Parse {
            context: ctx,
            msg: e.to_string(),
        })
    } else {
        serde_json::from_str(&text).map_err(|e| EspError::Parse {
            context: ctx,
            msg: e.to_string(),
        })
    }
}

/// Writes `text` to `path`, creating parent directories.
pub fn write_file(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|source| EspError::Io {
                path: dir.display().to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, text).map_err(|source| EspError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// xoshiro256** seeded through SplitMix64. Deterministic, no external crates.
#[derive(Debug, Clone)]
pub struct Rng {
    s: [u64; 4],
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut st = seed;
        let s = [
            splitmix(&mut st),
            splitmix(&mut st),
            splitmix(&mut st),
            splitmix(&mut st),
        ];
        Rng { s }
    }
    /// An independent stream `index` derived from `seed` (used so Monte Carlo
    /// trials can run in any order, or in parallel, with identical results).
    pub fn stream(seed: u64, index: u64) -> Self {
        let mut st = seed ^ index.wrapping_mul(0xD1B5_4A32_D192_ED03);
        let _ = splitmix(&mut st);
        Rng::new(splitmix(&mut st) ^ index)
    }
    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }
    /// Uniform float in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
    /// Uniform integer in [0, n). `n` must be > 0.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next_u64() as u128 * n as u128) >> 64) as usize
    }
    /// Standard normal sample (Box–Muller).
    pub fn normal(&mut self) -> f64 {
        let u1 = 1.0 - self.next_f64();
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
    /// Fisher–Yates shuffle.
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// Elo expected score of `a` against `b` (400-point logistic scale).
pub fn elo_expect(a: f64, b: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf((b - a) / 400.0))
}

/// Standard logistic function.
pub fn logistic(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// Wilson score interval for `wins` out of `n` at normal quantile `z`.
pub fn wilson(wins: f64, n: f64, z: f64) -> (f64, f64) {
    if n <= 0.0 {
        return (0.0, 1.0);
    }
    let p = wins / n;
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let centre = p + z2 / (2.0 * n);
    let margin = z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt();
    (
        ((centre - margin) / denom).max(0.0),
        ((centre + margin) / denom).min(1.0),
    )
}

/// Standard normal pdf.
pub fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

/// Standard normal cdf (Abramowitz–Stegun 7.1.26 erf approximation, |err| < 1.5e-7).
pub fn norm_cdf(x: f64) -> f64 {
    let z = x.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = 1.0 - poly * (-z * z).exp();
    if x >= 0.0 {
        0.5 * (1.0 + erf)
    } else {
        0.5 * (1.0 - erf)
    }
}

/// Rounds to `d` decimals (keeps JSON output short and stable).
pub fn round(x: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    (x * m).round() / m
}

/// Parses `YYYY-MM-DDTHH:MM` (or with a space) into minutes since 1970-01-01 00:00.
pub fn parse_datetime(s: &str) -> Result<i64> {
    let bad = || invalid(format!("bad datetime {s:?} (want YYYY-MM-DDTHH:MM)"));
    let s = s.trim();
    if s.len() < 16 {
        return Err(bad());
    }
    let num = |r: std::ops::Range<usize>| -> Result<i64> {
        s.get(r).and_then(|x| x.parse().ok()).ok_or_else(bad)
    };
    let (y, mo, d, h, mi) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 {
        return Err(bad());
    }
    Ok(days_from_civil(y, mo, d) * 1440 + h * 60 + mi)
}

/// Formats minutes since the epoch as `YYYY-MM-DDTHH:MM`.
pub fn format_datetime(m: i64) -> String {
    let days = m.div_euclid(1440);
    let rem = m.rem_euclid(1440);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}", rem / 60, rem % 60)
}

/// Howard Hinnant's days-from-civil.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`].
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// CLI conventions shared by the binaries: 0 ok, 1 check failure, 2 usage/IO/parse error.
pub mod cli {
    use std::process::ExitCode;

    pub const OK: u8 = 0;
    pub const CHECK_FAILED: u8 = 1;
    pub const USAGE: u8 = 2;

    /// Runs `f`, printing errors to stderr and mapping them to exit code 2.
    /// `f` returns `true` when every check passed.
    pub fn main<F: FnOnce() -> anyhow::Result<bool>>(f: F) -> ExitCode {
        match f() {
            Ok(true) => ExitCode::from(OK),
            Ok(false) => ExitCode::from(CHECK_FAILED),
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::from(USAGE)
            }
        }
    }

    /// Prints `text` to stdout, or writes it to `out` when given.
    pub fn emit(text: &str, out: Option<&std::path::Path>) -> anyhow::Result<()> {
        match out {
            Some(p) => crate::common::write_file(p, text)?,
            None => print!("{text}"),
        }
        Ok(())
    }

    /// Pretty JSON with a trailing newline.
    pub fn json<T: serde::Serialize>(v: &T) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(v)? + "\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_uniform() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut r = Rng::new(1);
        let mean: f64 = (0..10_000).map(|_| r.next_f64()).sum::<f64>() / 10_000.0;
        assert!((mean - 0.5).abs() < 0.02);
        assert!(Rng::stream(1, 0).next_u64() != Rng::stream(1, 1).next_u64());
    }

    #[test]
    fn datetime_roundtrip() {
        let m = parse_datetime("2026-03-01T18:30").unwrap();
        assert_eq!(format_datetime(m), "2026-03-01T18:30");
        assert_eq!(parse_datetime("1970-01-02T00:00").unwrap(), 1440);
        assert!(parse_datetime("2026-13-01T00:00").is_err());
    }

    #[test]
    fn stats_helpers() {
        assert!((norm_cdf(0.0) - 0.5).abs() < 1e-7);
        assert!((norm_cdf(1.96) - 0.975).abs() < 1e-3);
        let (lo, hi) = wilson(50.0, 100.0, 1.96);
        assert!(lo < 0.5 && hi > 0.5 && (lo - 0.404).abs() < 0.01);
        assert!((elo_expect(1500.0, 1500.0) - 0.5).abs() < 1e-12);
    }
}
