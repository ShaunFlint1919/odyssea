//! Compact ghost format (`.rcgh`) for time trials and rival ghosts.
//!
//! Two streams:
//! * **Inputs** — run-length encoded `ControlInput`s. Re-simulating them with
//!   `rc_core` reproduces the run bit-exactly (and is what gets verified).
//! * **Keyframes** — pose every N ticks, delta + zigzag-varint coded at Q8
//!   (≈4 mm) precision, so a ghost car can be rendered *without* running
//!   physics (cheap on low-end devices, robust to future physics changes).
//!
//! The payload is then DEFLATE-compressed and wrapped in the standard
//! `magic | version | ... | crc32` container.

use crate::replay::{Claims, Replay, REPLAY_FORMAT};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use rc_core::binio::{BinError, Reader, Writer};
use rc_core::hash::{hex64, parse_hex64};
use rc_core::{ControlInput, Simulation, Track, TuningFile};
use std::io::{Read, Write};
use thiserror::Error;

pub const GHOST_MAGIC: &[u8; 4] = b"RCGH";
pub const GHOST_VERSION: u16 = 1;
const FLAG_DEFLATE: u8 = 1;
/// Refuse to inflate payloads above this (zip-bomb guard): ~1 h at 60 Hz is < 2 MiB.
const MAX_RAW_PAYLOAD: usize = 64 << 20;

#[derive(Debug, Error)]
pub enum GhostError {
    #[error(transparent)]
    Bin(#[from] BinError),
    #[error("decompression failed: {0}")]
    Inflate(std::io::Error),
    #[error("invalid ghost: {0}")]
    Invalid(String),
}

/// Pose at Q8 fixed precision (raw Q16 >> 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Keyframe {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub heading: u16,
    pub speed: i32,
}

impl Keyframe {
    pub fn from_state(tick: u32, s: &rc_core::CarState) -> Self {
        Keyframe {
            tick,
            x: s.pos.x.0 >> 8,
            y: s.pos.y.0 >> 8,
            heading: s.heading.0,
            speed: s.speed.0 >> 8,
        }
    }
    pub fn xy_m(&self) -> (f64, f64) {
        (self.x as f64 / 256.0, self.y as f64 / 256.0)
    }
    pub fn speed_ms(&self) -> f64 {
        self.speed as f64 / 256.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ghost {
    pub track_hash: u64,
    pub vehicle_id: String,
    pub player: String,
    pub tick_rate: u16,
    pub lap_ticks: Vec<u32>,
    pub keyframe_interval: u16,
    pub inputs: Vec<ControlInput>,
    pub keyframes: Vec<Keyframe>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct GhostStats {
    pub ticks: u32,
    pub input_runs: u32,
    pub keyframes: u32,
    /// Naive size: 3 bytes/tick input + 14 bytes/keyframe.
    pub raw_bytes: u64,
    /// After RLE + delta/varint packing, before DEFLATE.
    pub packed_bytes: u64,
    /// Final file size.
    pub file_bytes: u64,
}

impl GhostStats {
    pub fn ratio(&self) -> f64 {
        if self.file_bytes == 0 {
            0.0
        } else {
            self.raw_bytes as f64 / self.file_bytes as f64
        }
    }
}

/// Interpolated playback pose.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Pose {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub heading_deg: f64,
    pub speed: f64,
}

impl Ghost {
    pub fn total_ticks(&self) -> u32 {
        self.inputs.len() as u32
    }
    pub fn duration_s(&self) -> f64 {
        self.total_ticks() as f64 / self.tick_rate.max(1) as f64
    }
    pub fn best_lap(&self) -> Option<u32> {
        self.lap_ticks.iter().copied().min()
    }

    /// Builds a ghost from a replay, re-simulating it to capture keyframes.
    pub fn from_replay(
        replay: &Replay,
        track: &Track,
        tuning: &TuningFile,
        keyframe_interval: u16,
    ) -> Result<Ghost, GhostError> {
        let veh = tuning.vehicle(&replay.vehicle_id).ok_or_else(|| {
            GhostError::Invalid(format!("unknown vehicle '{}'", replay.vehicle_id))
        })?;
        let mut keyframes = Vec::new();
        if keyframe_interval > 0 {
            let mut sim = Simulation::new(track, &veh.stats, &tuning.pickups, replay.tick_rate);
            keyframes.reserve(replay.inputs.len() / keyframe_interval as usize + 2);
            keyframes.push(Keyframe::from_state(0, &sim.car));
            for input in &replay.inputs {
                sim.step(*input);
                if sim.tick % keyframe_interval as u32 == 0
                    || sim.tick as usize == replay.inputs.len()
                {
                    keyframes.push(Keyframe::from_state(sim.tick, &sim.car));
                }
            }
        }
        Ok(Ghost {
            track_hash: parse_hex64(&replay.track_hash).ok_or_else(|| {
                GhostError::Invalid(format!("bad track hash '{}'", replay.track_hash))
            })?,
            vehicle_id: replay.vehicle_id.clone(),
            player: replay.player.clone().unwrap_or_default(),
            tick_rate: replay.tick_rate,
            lap_ticks: replay.claims.lap_ticks.clone(),
            keyframe_interval,
            inputs: replay.inputs.clone(),
            keyframes,
        })
    }

    pub fn to_replay(&self) -> Replay {
        let finish = (!self.lap_ticks.is_empty()).then(|| self.lap_ticks.iter().sum());
        Replay {
            format: REPLAY_FORMAT,
            track_hash: hex64(self.track_hash),
            vehicle_id: self.vehicle_id.clone(),
            tick_rate: self.tick_rate,
            seed: 0,
            player: (!self.player.is_empty()).then(|| self.player.clone()),
            inputs: self.inputs.clone(),
            claims: Claims {
                lap_ticks: self.lap_ticks.clone(),
                finish_tick: finish,
                samples: vec![],
            },
        }
    }

    fn pack_payload(&self) -> (Vec<u8>, u32) {
        let mut w = Writer::with_capacity(self.inputs.len() / 4 + self.keyframes.len() * 6 + 64);
        w.u64(self.track_hash);
        w.str(&self.vehicle_id);
        w.str(&self.player);
        w.u16(self.tick_rate);
        w.varint(self.lap_ticks.len() as u64);
        for l in &self.lap_ticks {
            w.varint(*l as u64);
        }
        w.u16(self.keyframe_interval);
        // Inputs: RLE runs.
        w.varint(self.inputs.len() as u64);
        let mut runs = 0u32;
        let mut i = 0;
        let mut run_buf = Writer::new();
        while i < self.inputs.len() {
            let cur = self.inputs[i];
            let mut j = i + 1;
            while j < self.inputs.len() && self.inputs[j] == cur {
                j += 1;
            }
            run_buf.varint((j - i) as u64);
            run_buf.bytes(&cur.to_bytes());
            runs += 1;
            i = j;
        }
        w.varint(runs as u64);
        w.bytes(&run_buf.buf);
        // Keyframes: delta coded.
        w.varint(self.keyframes.len() as u64);
        let mut prev = Keyframe::default();
        for k in &self.keyframes {
            w.varint((k.tick - prev.tick) as u64);
            w.svarint(k.x as i64 - prev.x as i64);
            w.svarint(k.y as i64 - prev.y as i64);
            w.svarint(k.heading.wrapping_sub(prev.heading) as i16 as i64);
            w.svarint(k.speed as i64 - prev.speed as i64);
            prev = *k;
        }
        (w.buf, runs)
    }

    /// Encodes to `.rcgh` bytes. `level` is the DEFLATE level 0..=9.
    pub fn encode(&self, level: u32) -> (Vec<u8>, GhostStats) {
        let (payload, runs) = self.pack_payload();
        let mut enc = DeflateEncoder::new(
            Vec::with_capacity(payload.len() / 2),
            Compression::new(level.min(9)),
        );
        enc.write_all(&payload).expect("writing to Vec cannot fail");
        let compressed = enc.finish().expect("writing to Vec cannot fail");
        let mut w = Writer::header(GHOST_MAGIC, GHOST_VERSION);
        w.u8(FLAG_DEFLATE);
        w.u32(payload.len() as u32);
        w.bytes(&compressed);
        let bytes = w.finish_with_crc();
        let stats = GhostStats {
            ticks: self.total_ticks(),
            input_runs: runs,
            keyframes: self.keyframes.len() as u32,
            raw_bytes: self.inputs.len() as u64 * 3 + self.keyframes.len() as u64 * 14,
            packed_bytes: payload.len() as u64,
            file_bytes: bytes.len() as u64,
        };
        (bytes, stats)
    }

    pub fn decode(data: &[u8]) -> Result<(Ghost, GhostStats), GhostError> {
        let (mut r, _v) = Reader::open_checked(data, GHOST_MAGIC, "ghost", GHOST_VERSION)?;
        let flags = r.u8()?;
        let raw_len = r.u32()? as usize;
        if raw_len > MAX_RAW_PAYLOAD {
            return Err(GhostError::Invalid(format!(
                "declared payload {raw_len} bytes exceeds limit"
            )));
        }
        let body = r.take(r.remaining())?;
        let payload = if flags & FLAG_DEFLATE != 0 {
            let mut out = Vec::with_capacity(raw_len);
            DeflateDecoder::new(body)
                .take(raw_len as u64 + 1)
                .read_to_end(&mut out)
                .map_err(GhostError::Inflate)?;
            out
        } else {
            body.to_vec()
        };
        if payload.len() != raw_len {
            return Err(GhostError::Invalid(format!(
                "payload is {} bytes, header says {raw_len}",
                payload.len()
            )));
        }
        let mut r = Reader::new(&payload);
        let track_hash = r.u64()?;
        let vehicle_id = r.str()?;
        let player = r.str()?;
        let tick_rate = r.u16()?;
        let nl = r.varint()? as usize;
        if nl > 1000 {
            return Err(GhostError::Invalid(format!("{nl} laps")));
        }
        let lap_ticks = (0..nl)
            .map(|_| r.varint().map(|v| v as u32))
            .collect::<Result<Vec<_>, _>>()?;
        let keyframe_interval = r.u16()?;
        let total = r.varint()? as usize;
        let runs = r.varint()? as usize;
        if total > raw_len * 255 || runs > total {
            return Err(GhostError::Invalid("input run table inconsistent".into()));
        }
        let mut inputs = Vec::with_capacity(total);
        for _ in 0..runs {
            let len = r.varint()? as usize;
            let b = r.take(3)?;
            let input = ControlInput::from_bytes([b[0], b[1], b[2]]);
            if inputs.len() + len > total {
                return Err(GhostError::Invalid(
                    "input runs exceed declared tick count".into(),
                ));
            }
            inputs.extend(std::iter::repeat_n(input, len));
        }
        if inputs.len() != total {
            return Err(GhostError::Invalid(format!(
                "decoded {} inputs, expected {total}",
                inputs.len()
            )));
        }
        let nk = r.varint()? as usize;
        if nk > r.remaining() {
            return Err(GhostError::Invalid("keyframe count exceeds payload".into()));
        }
        let mut keyframes = Vec::with_capacity(nk);
        let mut prev = Keyframe::default();
        for _ in 0..nk {
            let k = Keyframe {
                tick: prev.tick + r.varint()? as u32,
                x: (prev.x as i64 + r.svarint()?) as i32,
                y: (prev.y as i64 + r.svarint()?) as i32,
                heading: prev.heading.wrapping_add(r.svarint()? as i16 as u16),
                speed: (prev.speed as i64 + r.svarint()?) as i32,
            };
            keyframes.push(k);
            prev = k;
        }
        let ghost = Ghost {
            track_hash,
            vehicle_id,
            player,
            tick_rate,
            lap_ticks,
            keyframe_interval,
            inputs,
            keyframes,
        };
        let stats = GhostStats {
            ticks: ghost.total_ticks(),
            input_runs: runs as u32,
            keyframes: nk as u32,
            raw_bytes: total as u64 * 3 + nk as u64 * 14,
            packed_bytes: raw_len as u64,
            file_bytes: data.len() as u64,
        };
        Ok((ghost, stats))
    }

    /// Interpolated pose at fractional tick `t` (None without keyframes).
    pub fn sample(&self, t: f64) -> Option<Pose> {
        let ks = &self.keyframes;
        let first = ks.first()?;
        let last = ks.last()?;
        let t = t.clamp(first.tick as f64, last.tick as f64);
        let idx = ks
            .partition_point(|k| (k.tick as f64) <= t)
            .max(1)
            .min(ks.len() - 1);
        let (a, b) = if ks.len() == 1 {
            (first, first)
        } else {
            (&ks[idx - 1], &ks[idx])
        };
        let span = (b.tick - a.tick).max(1) as f64;
        let f = ((t - a.tick as f64) / span).clamp(0.0, 1.0);
        let (ax, ay) = a.xy_m();
        let (bx, by) = b.xy_m();
        let dh = b.heading.wrapping_sub(a.heading) as i16 as f64;
        let heading = (a.heading as f64 + dh * f).rem_euclid(65536.0) * 360.0 / 65536.0;
        Some(Pose {
            t: t / self.tick_rate.max(1) as f64,
            x: ax + (bx - ax) * f,
            y: ay + (by - ay) * f,
            heading_deg: heading,
            speed: a.speed_ms() + (b.speed_ms() - a.speed_ms()) * f,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ghost() -> Ghost {
        let mut inputs = vec![ControlInput::new(127, 0, 0); 500];
        inputs.extend(vec![ControlInput::new(127, 40, 1); 300]);
        let keyframes = (0..=8u32)
            .map(|i| Keyframe {
                tick: i * 100,
                x: i as i32 * 5000,
                y: -(i as i32) * 300,
                heading: (i * 9000) as u16,
                speed: 5000,
            })
            .collect();
        Ghost {
            track_hash: 0xABCD,
            vehicle_id: "rc_buggy".into(),
            player: "tester".into(),
            tick_rate: 60,
            lap_ticks: vec![400, 390],
            keyframe_interval: 100,
            inputs,
            keyframes,
        }
    }

    #[test]
    fn roundtrip_and_compresses() {
        let g = ghost();
        let (bytes, stats) = g.encode(9);
        let (back, _) = Ghost::decode(&bytes).unwrap();
        assert_eq!(back, g);
        assert!(stats.ratio() > 10.0, "ratio {}", stats.ratio());
    }

    #[test]
    fn rejects_corruption_and_interpolates() {
        let g = ghost();
        let (mut bytes, _) = g.encode(6);
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0x55;
        assert!(Ghost::decode(&bytes).is_err());
        let p = g.sample(150.0).unwrap();
        assert!((p.x - 7500.0 / 256.0).abs() < 1e-9);
    }
}
