//! Sound bank packer: header + per-sound blobs + sorted TOC + string table.
//!
//! ```text
//! 0   magic "GDTBANK\0"   8   version u16   10 flags u16   12 count u32
//! 16  toc_offset u64      24  strings_size u32             28 reserved u32
//! data blobs (16-byte aligned) ... TOC (count * 64 bytes, sorted by id hash) ... strings
//! ```
//! TOC entry (64 bytes): id_hash u64, name_off u32, name_len u32, data_off u64,
//! stored_size u32, raw_size u32, crc32 u32, sample_rate u32, frames u32,
//! channels u16, codec u8, compression u8, flags u16, volume_cb i16,
//! loop_start u32, loop_end u32, 4 reserved bytes.

use crate::common::{fnv1a64, AudioError, LoopRegion, Result, SampleFormat, Wav};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"GDTBANK\0";
pub const VERSION: u16 = 1;
const HEADER: usize = 32;
const ENTRY: usize = 64;

/// TOML manifest describing a bank.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub bank: BankSettings,
    #[serde(default, rename = "sound")]
    pub sounds: Vec<SoundDef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BankSettings {
    pub name: String,
    pub compress: bool,
    pub format: SampleFormat,
    /// Required sample rate for every sound (0 = any).
    pub sample_rate: u32,
    /// Maximum duration of a sound in seconds (0 = unlimited).
    pub max_duration_s: f64,
}

impl Default for BankSettings {
    fn default() -> Self {
        BankSettings {
            name: "bank".into(),
            compress: true,
            format: SampleFormat::Pcm16,
            sample_rate: 0,
            max_duration_s: 0.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundDef {
    pub id: String,
    pub file: String,
    #[serde(default)]
    pub volume_db: f32,
    /// Loop the whole sound, or use the file's `smpl` loop when present.
    #[serde(default, rename = "loop")]
    pub looping: bool,
}

/// One sound ready to be packed.
#[derive(Debug, Clone)]
pub struct PackInput {
    pub name: String,
    pub wav: Wav,
    pub volume_db: f32,
    pub looping: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub id_hash: u64,
    pub data_offset: u64,
    pub stored_size: u32,
    pub raw_size: u32,
    pub crc32: u32,
    pub sample_rate: u32,
    pub frames: u32,
    pub channels: u16,
    pub codec: u8,
    pub compressed: bool,
    pub looping: bool,
    pub volume_db: f32,
    pub loop_start: u32,
    pub loop_end: u32,
}

/// Check manifest-level problems (duplicate ids, hash collisions, empty ids).
pub fn manifest_problems(m: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashMap::new();
    for s in &m.sounds {
        if s.id.trim().is_empty() {
            out.push(format!("sound with file '{}' has an empty id", s.file));
            continue;
        }
        match seen.insert(fnv1a64(&s.id), s.id.clone()) {
            Some(prev) if prev == s.id => out.push(format!("duplicate id '{}'", s.id)),
            Some(prev) => out.push(format!("id hash collision: '{prev}' vs '{}'", s.id)),
            None => {}
        }
    }
    if m.sounds.is_empty() {
        out.push("manifest has no [[sound]] entries".into());
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(data);
    c.sum()
}

fn raw_bytes(w: &Wav, fmt: SampleFormat) -> Vec<u8> {
    let mut v = Vec::with_capacity(w.samples.len() * 4);
    for &s in &w.samples {
        match fmt {
            SampleFormat::Pcm16 => v.extend_from_slice(&crate::common::f32_to_i16(s).to_le_bytes()),
            SampleFormat::Float32 => v.extend_from_slice(&s.to_le_bytes()),
        }
    }
    v
}

/// Serialize a bank.
pub fn pack(
    inputs: &[PackInput],
    fmt: SampleFormat,
    compress: bool,
) -> Result<(Vec<u8>, Vec<Entry>)> {
    let mut out = vec![0u8; HEADER];
    let mut entries = Vec::with_capacity(inputs.len());
    // Encoding + deflate dominate and are independent per sound: run them in parallel
    // (order-preserving, so the bank bytes are identical to a sequential pack).
    let encoded = crate::common::par_map(inputs, |inp| -> Result<(Vec<u8>, u32, u32, bool)> {
        let raw = raw_bytes(&inp.wav, fmt);
        let crc = crc32(&raw);
        let raw_len = raw.len() as u32;
        if compress && !raw.is_empty() {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
            let z = enc
                .write_all(&raw)
                .and_then(|_| enc.finish())
                .map_err(|e| AudioError::Invalid(format!("deflate failed: {e}")))?;
            // Keep compression only if it saves at least 5 %.
            if z.len() * 20 < raw.len() * 19 {
                return Ok((z, raw_len, crc, true));
            }
        }
        Ok((raw, raw_len, crc, false))
    });
    for (inp, enc) in inputs.iter().zip(encoded) {
        let (stored, raw_len, crc, compressed) = enc?;
        while !out.len().is_multiple_of(16) {
            out.push(0);
        }
        let frames = inp.wav.frames() as u32;
        let lp = inp.wav.loops.first().copied().unwrap_or(LoopRegion {
            start: 0,
            end: frames.saturating_sub(1),
        });
        entries.push(Entry {
            name: inp.name.clone(),
            id_hash: fnv1a64(&inp.name),
            data_offset: out.len() as u64,
            stored_size: stored.len() as u32,
            raw_size: raw_len,
            crc32: crc,
            sample_rate: inp.wav.sample_rate,
            frames,
            channels: inp.wav.channels,
            codec: if fmt == SampleFormat::Pcm16 { 0 } else { 1 },
            compressed,
            looping: inp.looping,
            volume_db: inp.volume_db,
            loop_start: if inp.looping { lp.start } else { 0 },
            loop_end: if inp.looping { lp.end } else { 0 },
        });
        out.extend_from_slice(&stored);
    }
    entries.sort_by_key(|e| e.id_hash);
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
    let toc_offset = out.len() as u64;
    let mut strings = Vec::new();
    for e in &entries {
        let name_off = strings.len() as u32;
        strings.extend_from_slice(e.name.as_bytes());
        let mut rec = Vec::with_capacity(ENTRY);
        rec.extend_from_slice(&e.id_hash.to_le_bytes());
        rec.extend_from_slice(&name_off.to_le_bytes());
        rec.extend_from_slice(&(e.name.len() as u32).to_le_bytes());
        rec.extend_from_slice(&e.data_offset.to_le_bytes());
        for w in [e.stored_size, e.raw_size, e.crc32, e.sample_rate, e.frames] {
            rec.extend_from_slice(&w.to_le_bytes());
        }
        rec.extend_from_slice(&e.channels.to_le_bytes());
        rec.push(e.codec);
        rec.push(e.compressed as u8);
        rec.extend_from_slice(&(e.looping as u16).to_le_bytes());
        rec.extend_from_slice(&((e.volume_db * 100.0).round() as i16).to_le_bytes());
        rec.extend_from_slice(&e.loop_start.to_le_bytes());
        rec.extend_from_slice(&e.loop_end.to_le_bytes());
        rec.resize(ENTRY, 0);
        out.extend_from_slice(&rec);
    }
    out.extend_from_slice(&strings);
    let flags = entries.iter().any(|e| e.compressed) as u16;
    out[0..8].copy_from_slice(MAGIC);
    out[8..10].copy_from_slice(&VERSION.to_le_bytes());
    out[10..12].copy_from_slice(&flags.to_le_bytes());
    out[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    out[16..24].copy_from_slice(&toc_offset.to_le_bytes());
    out[24..28].copy_from_slice(&(strings.len() as u32).to_le_bytes());
    Ok((out, entries))
}

/// A parsed bank borrowing its bytes.
#[derive(Debug)]
pub struct Bank<'a> {
    pub bytes: &'a [u8],
    pub entries: Vec<Entry>,
}

fn rd<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N]> {
    b.get(at..at + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| AudioError::Parse(format!("bank truncated at offset {at}")))
}

/// Parse the header and table of contents.
pub fn parse(bytes: &[u8]) -> Result<Bank<'_>> {
    if rd::<8>(bytes, 0)? != *MAGIC {
        return Err(AudioError::Parse("not a GDTBANK file (bad magic)".into()));
    }
    let version = u16::from_le_bytes(rd(bytes, 8)?);
    if version != VERSION {
        return Err(AudioError::Parse(format!(
            "unsupported bank version {version}"
        )));
    }
    let count = u32::from_le_bytes(rd(bytes, 12)?) as usize;
    let toc = u64::from_le_bytes(rd(bytes, 16)?) as usize;
    let strings_size = u32::from_le_bytes(rd(bytes, 24)?) as usize;
    let strings_at = toc
        .checked_add(
            count
                .checked_mul(ENTRY)
                .ok_or_else(|| AudioError::Parse("count overflow".into()))?,
        )
        .ok_or_else(|| AudioError::Parse("toc overflow".into()))?;
    let strings = bytes
        .get(strings_at..strings_at + strings_size)
        .ok_or_else(|| AudioError::Parse("string table out of bounds".into()))?;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let b = toc + i * ENTRY;
        let u32_at = |o: usize| rd::<4>(bytes, b + o).map(u32::from_le_bytes);
        let name_off = u32_at(8)? as usize;
        let name_len = u32_at(12)? as usize;
        let name = strings
            .get(name_off..name_off + name_len)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .ok_or_else(|| AudioError::Parse(format!("entry {i}: name out of bounds")))?;
        entries.push(Entry {
            name,
            id_hash: u64::from_le_bytes(rd(bytes, b)?),
            data_offset: u64::from_le_bytes(rd(bytes, b + 16)?),
            stored_size: u32_at(24)?,
            raw_size: u32_at(28)?,
            crc32: u32_at(32)?,
            sample_rate: u32_at(36)?,
            frames: u32_at(40)?,
            channels: u16::from_le_bytes(rd(bytes, b + 44)?),
            codec: rd::<1>(bytes, b + 46)?[0],
            compressed: rd::<1>(bytes, b + 47)?[0] != 0,
            looping: u16::from_le_bytes(rd(bytes, b + 48)?) & 1 != 0,
            volume_db: i16::from_le_bytes(rd(bytes, b + 50)?) as f32 / 100.0,
            loop_start: u32_at(52)?,
            loop_end: u32_at(56)?,
        });
    }
    Ok(Bank { bytes, entries })
}

impl Bank<'_> {
    /// Binary search by id (entries are sorted by hash).
    pub fn find(&self, id: &str) -> Option<&Entry> {
        let h = fnv1a64(id);
        self.entries
            .binary_search_by_key(&h, |e| e.id_hash)
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Decompress and verify one entry's raw sample bytes.
    pub fn raw(&self, e: &Entry) -> Result<Vec<u8>> {
        let start = e.data_offset as usize;
        let stored = self
            .bytes
            .get(start..start + e.stored_size as usize)
            .ok_or_else(|| AudioError::Parse(format!("'{}': data out of bounds", e.name)))?;
        let raw = if e.compressed {
            let mut v = Vec::with_capacity(e.raw_size as usize);
            flate2::read::DeflateDecoder::new(stored)
                .read_to_end(&mut v)
                .map_err(|err| AudioError::Parse(format!("'{}': inflate failed: {err}", e.name)))?;
            v
        } else {
            stored.to_vec()
        };
        if raw.len() != e.raw_size as usize {
            return Err(AudioError::Parse(format!("'{}': size mismatch", e.name)));
        }
        if crc32(&raw) != e.crc32 {
            return Err(AudioError::Parse(format!("'{}': CRC mismatch", e.name)));
        }
        Ok(raw)
    }

    /// Decode one entry back to a WAV (with its loop if any).
    pub fn wav(&self, e: &Entry) -> Result<Wav> {
        let raw = self.raw(e)?;
        let samples: Vec<f32> = match e.codec {
            0 => raw
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                .collect(),
            1 => raw
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect(),
            c => {
                return Err(AudioError::Parse(format!(
                    "'{}': unknown codec {c}",
                    e.name
                )))
            }
        };
        let mut w = Wav::new(e.sample_rate, e.channels.max(1), samples);
        if e.looping {
            w.loops.push(LoopRegion {
                start: e.loop_start,
                end: e.loop_end,
            });
        }
        Ok(w)
    }

    /// Check every entry; returns human-readable problems.
    pub fn verify(&self) -> Vec<String> {
        let mut out = Vec::new();
        for w in self.entries.windows(2) {
            if w[0].id_hash >= w[1].id_hash {
                out.push(format!("TOC not sorted/unique at '{}'", w[1].name));
            }
        }
        // Inflate + CRC of every entry in parallel; problems are reported in TOC order.
        let errors = crate::common::par_map(&self.entries, |e| self.raw(e).err());
        for (e, err) in self.entries.iter().zip(errors) {
            if fnv1a64(&e.name) != e.id_hash {
                out.push(format!("'{}': id hash does not match name", e.name));
            }
            if let Some(err) = err {
                out.push(err.to_string());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, n: usize) -> PackInput {
        let s = (0..n).map(|i| ((i % 50) as f32 / 50.0) - 0.5).collect();
        PackInput {
            name: name.into(),
            wav: Wav::new(22050, 1, s),
            volume_db: -3.0,
            looping: name.contains("loop"),
        }
    }

    #[test]
    fn pack_parse_roundtrip_and_lookup() {
        let ins = vec![
            input("ui/click", 500),
            input("amb/loop", 5000),
            input("x", 0),
        ];
        let (bytes, _) = pack(&ins, SampleFormat::Pcm16, true).unwrap();
        let bank = parse(&bytes).unwrap();
        assert_eq!(bank.entries.len(), 3);
        assert!(bank.verify().is_empty());
        let e = bank.find("amb/loop").unwrap();
        assert!(e.compressed && e.looping);
        assert_eq!(e.volume_db, -3.0);
        let w = bank.wav(e).unwrap();
        assert_eq!(w.frames(), 5000);
        assert_eq!(w.loops[0].end, 4999);
        assert!((w.samples[10] - ins[1].wav.samples[10]).abs() < 1e-3);
        assert!(bank.find("missing").is_none());
    }

    #[test]
    fn corruption_and_bad_manifest_detected() {
        let (mut bytes, entries) = pack(&[input("a", 300)], SampleFormat::Float32, false).unwrap();
        bytes[entries[0].data_offset as usize + 5] ^= 0xFF;
        assert!(!parse(&bytes).unwrap().verify().is_empty());
        assert!(parse(b"nope").is_err());
        let m: Manifest = toml::from_str(
            "[[sound]]\nid = \"a\"\nfile = \"a.wav\"\n[[sound]]\nid = \"a\"\nfile = \"b.wav\"\n",
        )
        .unwrap();
        assert_eq!(manifest_problems(&m).len(), 1);
    }
}
