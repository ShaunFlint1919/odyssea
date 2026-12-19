//! Shared building blocks: deterministic RNG, bit packing, simulated links.

use serde::{Deserialize, Serialize};
use std::process::ExitCode;

/// Library-wide error type.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {path}: {msg}")]
    Parse { path: String, msg: String },
    #[error("invalid configuration: {0}")]
    Invalid(String),
    #[error("bit reader overrun: wanted {wanted} bits at bit {at}, buffer has {len} bits")]
    Overrun { wanted: u32, at: usize, len: usize },
}

pub type Result<T> = std::result::Result<T, NetError>;

/// Read a file to string with a path-carrying error.
pub fn read_file(path: &str) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| NetError::Io {
        path: path.to_string(),
        source,
    })
}

/// Parse a TOML file into `T`.
pub fn load_toml<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    let text = read_file(path)?;
    toml::from_str(&text).map_err(|e| NetError::Parse {
        path: path.to_string(),
        msg: e.to_string(),
    })
}

/// Parse a JSON file into `T`.
pub fn load_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    let text = read_file(path)?;
    serde_json::from_str(&text).map_err(|e| NetError::Parse {
        path: path.to_string(),
        msg: e.to_string(),
    })
}

/// Map a tool result onto the shared exit-code convention:
/// 0 = ok, 1 = check failure, 2 = usage / IO / parse error.
pub fn finish<E: std::fmt::Display>(r: std::result::Result<bool, E>) -> ExitCode {
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// SplitMix64 based deterministic generator (no external `rand`).
#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Derive an independent stream for a sub-system.
    pub fn fork(&mut self, salt: u64) -> Rng {
        Rng::new(self.next_u64() ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform integer in [lo, hi] inclusive.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + self.next_u64() % (hi - lo + 1)
    }

    /// Uniform float in [lo, hi).
    pub fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }

    /// Standard normal via Box-Muller.
    pub fn normal(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

/// FNV-1a 64-bit hasher used for deterministic checksums.
#[derive(Debug, Clone, Copy)]
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    pub fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    pub fn write_i64(&mut self, v: i64) {
        self.write(&v.to_le_bytes());
    }
    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// Bit-level writer. `clear` keeps the allocation so it can be reused per tick.
#[derive(Debug, Default, Clone)]
pub struct BitWriter {
    buf: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    pub fn with_capacity(bytes: usize) -> Self {
        BitWriter {
            buf: Vec::with_capacity(bytes),
            bits: 0,
        }
    }
    pub fn clear(&mut self) {
        self.buf.clear();
        self.bits = 0;
    }
    /// Write the low `n` bits of `value` (n <= 64), LSB first.
    pub fn write(&mut self, value: u64, n: u32) {
        debug_assert!(n <= 64);
        // byte-at-a-time; same bit layout as writing one bit at a time
        let mut v = if n >= 64 {
            value
        } else {
            value & ((1u64 << n) - 1)
        };
        let mut left = n;
        while left > 0 {
            let off = (self.bits % 8) as u32;
            if off == 0 {
                self.buf.push(0);
            }
            let take = (8 - off).min(left);
            let byte = self.bits / 8;
            self.buf[byte] |= ((v & ((1u64 << take) - 1)) << off) as u8;
            v >>= take;
            self.bits += take as usize;
            left -= take;
        }
    }
    pub fn write_bool(&mut self, b: bool) {
        self.write(u64::from(b), 1);
    }
    pub fn bit_len(&self) -> usize {
        self.bits
    }
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
}

/// Bounds-checked bit reader matching [`BitWriter`].
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    buf: &'a [u8],
    pos: usize,
    len_bits: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(buf: &'a [u8], len_bits: usize) -> Self {
        BitReader {
            buf,
            pos: 0,
            len_bits: len_bits.min(buf.len() * 8),
        }
    }
    pub fn read(&mut self, n: u32) -> Result<u64> {
        if self.pos + n as usize > self.len_bits {
            return Err(NetError::Overrun {
                wanted: n,
                at: self.pos,
                len: self.len_bits,
            });
        }
        // byte-at-a-time; same result as reading one bit at a time
        let mut v = 0u64;
        let mut got = 0u32;
        while got < n {
            let off = (self.pos % 8) as u32;
            let take = (8 - off).min(n - got);
            let bits = (u64::from(self.buf[self.pos / 8]) >> off) & ((1u64 << take) - 1);
            v |= bits << got;
            got += take;
            self.pos += take as usize;
        }
        Ok(v)
    }
    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.read(1)? == 1)
    }
    pub fn position(&self) -> usize {
        self.pos
    }
}

/// Number of bits needed to represent values in [0, max].
pub fn bits_for(max: u64) -> u32 {
    if max == 0 {
        1
    } else {
        64 - max.leading_zeros()
    }
}

/// A one-way link profile: base latency, jitter and loss.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct LinkProfile {
    /// One-way base latency in milliseconds.
    pub latency_ms: f64,
    /// Standard deviation of the (half-normal) jitter in milliseconds.
    pub jitter_ms: f64,
    /// Packet loss probability in [0, 1].
    pub loss: f64,
    /// Probability of a latency spike of `4 * jitter + 20` ms.
    #[serde(default)]
    pub spike: f64,
}

impl LinkProfile {
    /// Built-in named profiles.
    pub fn named(name: &str) -> Option<LinkProfile> {
        let p = |latency_ms, jitter_ms, loss, spike| LinkProfile {
            latency_ms,
            jitter_ms,
            loss,
            spike,
        };
        Some(match name {
            "lan" => p(1.0, 0.2, 0.0, 0.0),
            "good" => p(20.0, 2.0, 0.005, 0.001),
            "wifi" => p(35.0, 8.0, 0.02, 0.01),
            "mobile" => p(60.0, 20.0, 0.05, 0.03),
            "bad" => p(120.0, 40.0, 0.15, 0.05),
            _ => return None,
        })
    }
    pub const NAMES: [&'static str; 5] = ["lan", "good", "wifi", "mobile", "bad"];

    /// Parse either a profile name or `latency,jitter,loss[,spike]`.
    pub fn parse(s: &str) -> Result<LinkProfile> {
        if let Some(p) = LinkProfile::named(s) {
            return Ok(p);
        }
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() < 3 || parts.len() > 4 {
            return Err(NetError::Invalid(format!(
                "link profile '{s}': expected one of {:?} or 'latency,jitter,loss[,spike]'",
                LinkProfile::NAMES
            )));
        }
        let num = |t: &str| {
            t.trim()
                .parse::<f64>()
                .map_err(|_| NetError::Invalid(format!("link profile '{s}': bad number '{t}'")))
        };
        let prof = LinkProfile {
            latency_ms: num(parts[0])?,
            jitter_ms: num(parts[1])?,
            loss: num(parts[2])?,
            spike: if parts.len() == 4 {
                num(parts[3])?
            } else {
                0.0
            },
        };
        if !(0.0..=1.0).contains(&prof.loss) || prof.latency_ms < 0.0 || prof.jitter_ms < 0.0 {
            return Err(NetError::Invalid(format!(
                "link profile '{s}' out of range"
            )));
        }
        Ok(prof)
    }
}

/// Simulated one-way link: decides loss and arrival time on a virtual clock.
#[derive(Debug, Clone)]
pub struct SimLink {
    pub profile: LinkProfile,
    rng: Rng,
}

impl SimLink {
    pub fn new(profile: LinkProfile, seed: u64) -> Self {
        SimLink {
            profile,
            rng: Rng::new(seed),
        }
    }
    /// One-way delay sample in ms (always >= base latency).
    pub fn delay(&mut self) -> f64 {
        let mut d = self.profile.latency_ms + self.rng.normal().abs() * self.profile.jitter_ms;
        if self.profile.spike > 0.0 && self.rng.chance(self.profile.spike) {
            d += 4.0 * self.profile.jitter_ms + 20.0;
        }
        d
    }
    /// Returns the arrival time for a packet sent at `now_ms`, or None if lost.
    pub fn transit(&mut self, now_ms: f64) -> Option<f64> {
        if self.rng.chance(self.profile.loss) {
            return None;
        }
        Some(now_ms + self.delay())
    }
}

/// Packets in flight on a virtual clock. Capacity is reserved up front so
/// steady-state pushes do not allocate.
#[derive(Debug, Clone)]
pub struct InFlight<T> {
    items: Vec<(f64, T)>,
}

impl<T: Copy> InFlight<T> {
    pub fn with_capacity(n: usize) -> Self {
        InFlight {
            items: Vec::with_capacity(n),
        }
    }
    pub fn push(&mut self, arrive_ms: f64, item: T) {
        self.items.push((arrive_ms, item));
    }
    /// Pop the earliest packet that has arrived by `now_ms`.
    pub fn pop_ready(&mut self, now_ms: f64) -> Option<(f64, T)> {
        let mut best: Option<usize> = None;
        for (i, (t, _)) in self.items.iter().enumerate() {
            if *t <= now_ms && best.is_none_or(|b| *t < self.items[b].0) {
                best = Some(i);
            }
        }
        best.map(|i| self.items.swap_remove(i))
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Percentile (0..=100) of an unsorted slice; sorts `scratch` in place.
pub fn percentile(scratch: &mut [f64], p: f64) -> f64 {
    if scratch.is_empty() {
        return 0.0;
    }
    scratch.sort_by(|a, b| a.total_cmp(b));
    let rank = (p / 100.0 * (scratch.len() - 1) as f64).round() as usize;
    scratch[rank.min(scratch.len() - 1)]
}

pub fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

/// UDP + IPv4 header bytes.
pub const UDP_IPV4_HEADER: usize = 28;
/// UDP + IPv6 header bytes.
pub const UDP_IPV6_HEADER: usize = 48;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_packing_matches_bit_at_a_time_reference() {
        let mut rng = Rng::new(42);
        let mut w = BitWriter::default();
        let mut reference: Vec<u8> = Vec::new();
        let mut ref_bits = 0usize;
        let mut items = Vec::new();
        for _ in 0..5000 {
            let n = (rng.next_u64() % 65) as u32;
            let v = rng.next_u64();
            w.write(v, n);
            for i in 0..n {
                if ref_bits / 8 == reference.len() {
                    reference.push(0);
                }
                if (v >> i) & 1 == 1 {
                    reference[ref_bits / 8] |= 1 << (ref_bits % 8);
                }
                ref_bits += 1;
            }
            items.push((v, n));
        }
        assert_eq!(w.bytes(), &reference[..]);
        assert_eq!(w.bit_len(), ref_bits);
        let mut r = BitReader::new(w.bytes(), w.bit_len());
        for (v, n) in items {
            let want = if n == 64 { v } else { v & ((1u64 << n) - 1) };
            assert_eq!(r.read(n).unwrap(), want);
        }
        assert!(r.read(1).is_err());
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let x = Rng::new(8).next_u64();
        assert_ne!(Rng::new(7).next_u64(), x);
    }

    #[test]
    fn bit_roundtrip_and_overrun() {
        let mut w = BitWriter::with_capacity(16);
        w.write(5, 3);
        w.write(0xABCD, 16);
        w.write_bool(true);
        w.write(u64::MAX, 64);
        let mut r = BitReader::new(w.bytes(), w.bit_len());
        assert_eq!(r.read(3).unwrap(), 5);
        assert_eq!(r.read(16).unwrap(), 0xABCD);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read(64).unwrap(), u64::MAX);
        assert!(r.read(1).is_err());
    }

    #[test]
    fn link_loss_rate_is_close() {
        let prof = LinkProfile::parse("10,2,0.25").unwrap();
        let mut l = SimLink::new(prof, 3);
        let lost = (0..10_000).filter(|_| l.transit(0.0).is_none()).count();
        assert!((2200..2800).contains(&lost), "lost {lost}");
        assert!(LinkProfile::parse("bogus").is_err());
    }

    #[test]
    fn inflight_orders_by_arrival() {
        let mut q = InFlight::with_capacity(4);
        q.push(5.0, 'b');
        q.push(3.0, 'a');
        q.push(9.0, 'c');
        assert_eq!(q.pop_ready(6.0).unwrap().1, 'a');
        assert_eq!(q.pop_ready(6.0).unwrap().1, 'b');
        assert!(q.pop_ready(6.0).is_none());
        assert_eq!(bits_for(255), 8);
        assert_eq!(bits_for(256), 9);
    }
}
