//! `retro-compress`: classic small-machine compression codecs with
//! round-trip verification and decompression-cost estimates.
//!
//! * **RLE** – control byte `c < 128`: `c+1` literal bytes follow;
//!   `c >= 128`: the next byte repeats `c - 125` times (3..=130).
//! * **LZSS** – flag byte announcing 8 items (bit set = literal). A match is
//!   `offset-1` (u8 when the window is ≤ 256, else u16 LE) and `len-3` (u8).
//!   Matching uses hash chains plus one-step lazy evaluation.
//! * **Huffman** – canonical codes limited to 15 bits, a 128-byte nibble
//!   table of code lengths, MSB-first bit stream.
//!
//! Container: `"RZ"`, codec byte, window log2 byte, original length (u32 LE),
//! payload. Every pack is decoded again and compared before it is reported.

use crate::common::{Result, RetroError, Rng};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    Stored,
    Rle,
    Lz,
    Huff,
}

impl Codec {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "stored" | "none" => Ok(Codec::Stored),
            "rle" => Ok(Codec::Rle),
            "lz" | "lzss" | "lz77" => Ok(Codec::Lz),
            "huff" | "huffman" => Ok(Codec::Huff),
            _ => Err(RetroError::invalid(format!(
                "unknown codec '{s}' (stored, rle, lz, huff)"
            ))),
        }
    }
    fn id(self) -> u8 {
        self as u8
    }
    fn from_id(b: u8) -> Result<Self> {
        [Codec::Stored, Codec::Rle, Codec::Lz, Codec::Huff]
            .get(b as usize)
            .copied()
            .ok_or_else(|| RetroError::invalid(format!("unknown codec id {b}")))
    }
}

fn corrupt(msg: &str) -> RetroError {
    RetroError::invalid(format!("corrupt stream: {msg}"))
}

// ---------------------------------------------------------------- RLE

pub fn rle_encode(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut lit: Vec<u8> = Vec::new();
    let flush = |lit: &mut Vec<u8>, out: &mut Vec<u8>| {
        for chunk in lit.chunks(128) {
            out.push((chunk.len() - 1) as u8);
            out.extend_from_slice(chunk);
        }
        lit.clear();
    };
    let mut i = 0;
    while i < d.len() {
        let mut run = 1;
        while i + run < d.len() && d[i + run] == d[i] && run < 130 {
            run += 1;
        }
        if run >= 3 {
            flush(&mut lit, &mut out);
            out.push((run + 125) as u8);
            out.push(d[i]);
            i += run;
        } else {
            lit.push(d[i]);
            i += 1;
        }
    }
    flush(&mut lit, &mut out);
    out
}

pub fn rle_decode(s: &[u8], n: usize) -> Result<(Vec<u8>, u64)> {
    let (mut out, mut i, mut cost) = (Vec::with_capacity(n), 0, 0u64);
    while out.len() < n {
        let c = *s.get(i).ok_or_else(|| corrupt("rle truncated"))?;
        i += 1;
        cost += 25;
        if c < 128 {
            let len = c as usize + 1;
            out.extend_from_slice(s.get(i..i + len).ok_or_else(|| corrupt("rle literal"))?);
            i += len;
        } else {
            let b = *s.get(i).ok_or_else(|| corrupt("rle run"))?;
            i += 1;
            out.extend(std::iter::repeat_n(b, c as usize - 125));
        }
    }
    cost += 14 * out.len() as u64;
    Ok((out, cost))
}

// ---------------------------------------------------------------- LZSS

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;

struct Matcher<'a> {
    d: &'a [u8],
    window: usize,
    heads: HashMap<[u8; 3], Vec<usize>>,
}

impl<'a> Matcher<'a> {
    fn insert(&mut self, i: usize) {
        if i + 3 <= self.d.len() {
            self.heads
                .entry([self.d[i], self.d[i + 1], self.d[i + 2]])
                .or_default()
                .push(i);
        }
    }
    fn best(&self, i: usize) -> (usize, usize) {
        if i + MIN_MATCH > self.d.len() {
            return (0, 0);
        }
        let key = [self.d[i], self.d[i + 1], self.d[i + 2]];
        let mut best = (0, 0);
        if let Some(c) = self.heads.get(&key) {
            for &p in c.iter().rev().take(64) {
                if i - p > self.window {
                    break;
                }
                let max = (self.d.len() - i).min(MAX_MATCH);
                let mut l = 0;
                while l < max && self.d[p + l] == self.d[i + l] {
                    l += 1;
                }
                if l > best.1 {
                    best = (i - p, l);
                    if l == max {
                        break;
                    }
                }
            }
        }
        best
    }
}

pub fn lz_encode(d: &[u8], window: usize) -> Vec<u8> {
    let wide = window > 256;
    let mut m = Matcher {
        d,
        window,
        heads: HashMap::new(),
    };
    let mut out = Vec::new();
    let (mut flag_pos, mut nitems) = (0usize, 8u32);
    let mut i = 0;
    while i < d.len() {
        if nitems == 8 {
            flag_pos = out.len();
            out.push(0);
            nitems = 0;
        }
        let (mut off, mut len) = m.best(i);
        if len >= MIN_MATCH {
            // Lazy evaluation: prefer a literal if the next position matches longer.
            m.insert(i);
            let (_, next) = m.best(i + 1);
            if next > len + 1 {
                len = 0;
                off = 0;
            }
        } else {
            m.insert(i);
        }
        if len >= MIN_MATCH {
            if wide {
                out.extend_from_slice(&((off - 1) as u16).to_le_bytes());
            } else {
                out.push((off - 1) as u8);
            }
            out.push((len - MIN_MATCH) as u8);
            for k in 1..len {
                m.insert(i + k);
            }
            i += len;
        } else {
            out[flag_pos] |= 1 << nitems;
            out.push(d[i]);
            i += 1;
        }
        nitems += 1;
    }
    out
}

pub fn lz_decode(s: &[u8], n: usize, window: usize) -> Result<(Vec<u8>, u64)> {
    let wide = window > 256;
    let (mut out, mut i, mut cost) = (Vec::with_capacity(n), 0, 0u64);
    while out.len() < n {
        let flags = *s.get(i).ok_or_else(|| corrupt("lz flags"))?;
        i += 1;
        cost += 30;
        for bit in 0..8 {
            if out.len() >= n {
                break;
            }
            if flags & (1 << bit) != 0 {
                out.push(*s.get(i).ok_or_else(|| corrupt("lz literal"))?);
                i += 1;
                cost += 20;
            } else {
                let off = if wide {
                    let b = s.get(i..i + 2).ok_or_else(|| corrupt("lz offset"))?;
                    i += 2;
                    u16::from_le_bytes([b[0], b[1]]) as usize + 1
                } else {
                    i += 1;
                    *s.get(i - 1).ok_or_else(|| corrupt("lz offset"))? as usize + 1
                };
                let len = *s.get(i).ok_or_else(|| corrupt("lz length"))? as usize + MIN_MATCH;
                i += 1;
                if off > out.len() {
                    return Err(corrupt("lz offset before start"));
                }
                let start = out.len() - off;
                for k in 0..len {
                    out.push(out[start + k]);
                }
                cost += 40 + 12 * len as u64;
            }
        }
    }
    Ok((out, cost))
}

// ---------------------------------------------------------------- Huffman

const MAX_BITS: u8 = 15;

/// Code lengths for 256 symbols (0 = unused), limited to 15 bits by
/// repeatedly flattening the frequency distribution.
pub fn huff_lengths(d: &[u8]) -> [u8; 256] {
    let mut freq = [0u64; 256];
    for b in d {
        freq[*b as usize] += 1;
    }
    loop {
        let mut lens = [0u8; 256];
        // nodes: (weight, id); leaves 0..256, internal 256..
        let mut nodes: Vec<(u64, usize)> = (0..256)
            .filter(|s| freq[*s] > 0)
            .map(|s| (freq[s], s))
            .collect();
        if nodes.len() == 1 {
            lens[nodes[0].1] = 1;
            return lens;
        }
        let mut parent: Vec<usize> = vec![usize::MAX; 512];
        let mut next = 256;
        while nodes.len() > 1 {
            nodes.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
            let a = nodes.pop().unwrap_or_default();
            let b = nodes.pop().unwrap_or_default();
            parent[a.1] = next;
            parent[b.1] = next;
            nodes.push((a.0 + b.0, next));
            next += 1;
        }
        let mut too_long = false;
        for s in 0..256 {
            if freq[s] == 0 {
                continue;
            }
            let (mut depth, mut n) = (0u8, s);
            while parent[n] != usize::MAX {
                n = parent[n];
                depth += 1;
            }
            too_long |= depth > MAX_BITS;
            lens[s] = depth;
        }
        if !too_long {
            return lens;
        }
        for f in freq.iter_mut().filter(|f| **f > 0) {
            *f = (*f).div_ceil(2);
        }
    }
}

/// Canonical code assignment: (code, length) per symbol.
fn canonical(lens: &[u8; 256]) -> Vec<(u32, u8)> {
    let mut syms: Vec<usize> = (0..256).filter(|s| lens[*s] > 0).collect();
    syms.sort_by_key(|s| (lens[*s], *s));
    let mut codes = vec![(0u32, 0u8); 256];
    let (mut code, mut prev) = (0u32, 0u8);
    for s in syms {
        code <<= lens[s] - prev;
        prev = lens[s];
        codes[s] = (code, prev);
        code += 1;
    }
    codes
}

pub fn huff_encode(d: &[u8]) -> Vec<u8> {
    let lens = huff_lengths(d);
    let codes = canonical(&lens);
    let mut out: Vec<u8> = lens.chunks(2).map(|p| (p[0] << 4) | p[1]).collect();
    let (mut acc, mut nbits) = (0u64, 0u32);
    for b in d {
        let (c, l) = codes[*b as usize];
        acc = (acc << l) | c as u64;
        nbits += l as u32;
        while nbits >= 8 {
            out.push((acc >> (nbits - 8)) as u8);
            nbits -= 8;
        }
    }
    if nbits > 0 {
        out.push((acc << (8 - nbits)) as u8);
    }
    out
}

pub fn huff_decode(s: &[u8], n: usize) -> Result<(Vec<u8>, u64)> {
    if s.len() < 128 {
        return Err(corrupt("huffman table"));
    }
    let mut lens = [0u8; 256];
    for (i, b) in s[..128].iter().enumerate() {
        lens[2 * i] = b >> 4;
        lens[2 * i + 1] = b & 15;
    }
    let codes = canonical(&lens);
    let mut table: HashMap<(u32, u8), u8> = HashMap::new();
    for (sym, (c, l)) in codes.iter().enumerate() {
        if *l > 0 {
            table.insert((*c, *l), sym as u8);
        }
    }
    let (mut out, mut cost) = (Vec::with_capacity(n), 0u64);
    let (mut code, mut len, mut pos) = (0u32, 0u8, 128 * 8);
    while out.len() < n {
        let byte = *s.get(pos / 8).ok_or_else(|| corrupt("huffman bits"))?;
        code = (code << 1) | ((byte >> (7 - pos % 8)) & 1) as u32;
        len += 1;
        pos += 1;
        cost += 12;
        if let Some(sym) = table.get(&(code, len)) {
            out.push(*sym);
            cost += 20;
            code = 0;
            len = 0;
        } else if len > MAX_BITS {
            return Err(corrupt("invalid huffman code"));
        }
    }
    Ok((out, cost))
}

// ---------------------------------------------------------------- container

pub fn pack(d: &[u8], codec: Codec, window: usize) -> Vec<u8> {
    let wlog = window.next_power_of_two().trailing_zeros() as u8;
    let mut out = vec![b'R', b'Z', codec.id(), wlog];
    out.extend_from_slice(&(d.len() as u32).to_le_bytes());
    out.extend(match codec {
        Codec::Stored => d.to_vec(),
        Codec::Rle => rle_encode(d),
        Codec::Lz => lz_encode(d, 1 << wlog),
        Codec::Huff => huff_encode(d),
    });
    out
}

/// Decode a container; returns the data and an estimated decode cost in
/// CPU cycles for a simple 8-bit machine.
pub fn unpack(s: &[u8]) -> Result<(Vec<u8>, Codec, u64)> {
    if s.len() < 8 || &s[..2] != b"RZ" {
        return Err(corrupt("missing RZ header"));
    }
    let codec = Codec::from_id(s[2])?;
    let window = 1usize << s[3].min(16);
    let n = u32::from_le_bytes([s[4], s[5], s[6], s[7]]) as usize;
    let p = &s[8..];
    let (d, cost) = match codec {
        Codec::Stored => (
            p.get(..n).ok_or_else(|| corrupt("stored"))?.to_vec(),
            10 * n as u64,
        ),
        Codec::Rle => rle_decode(p, n)?,
        Codec::Lz => lz_decode(p, n, window)?,
        Codec::Huff => huff_decode(p, n)?,
    };
    Ok((d, codec, cost))
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchRow {
    pub codec: Codec,
    pub packed_bytes: usize,
    pub ratio: f32,
    pub decode_cycles: u64,
    pub decode_frames: f32,
    pub roundtrip_ok: bool,
}

pub fn bench(d: &[u8], window: usize, frame_cycles: u64) -> Result<Vec<BenchRow>> {
    let mut rows = Vec::new();
    for codec in [Codec::Stored, Codec::Rle, Codec::Lz, Codec::Huff] {
        let packed = pack(d, codec, window);
        let (back, _, cycles) = unpack(&packed)?;
        rows.push(BenchRow {
            codec,
            packed_bytes: packed.len(),
            ratio: packed.len() as f32 / d.len().max(1) as f32,
            decode_cycles: cycles,
            decode_frames: cycles as f32 / frame_cycles.max(1) as f32,
            roundtrip_ok: back == d,
        });
    }
    Ok(rows)
}

/// Synthetic "level-like" data: runs, repeated rows and noise.
pub fn synthetic(n: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut d = Vec::with_capacity(n);
    while d.len() < n {
        match rng.below(4) {
            0 => {
                let b = rng.below(8) as u8;
                d.extend(std::iter::repeat_n(b, 3 + rng.below(30)));
            }
            1 if d.len() > 32 => {
                let start = d.len() - 32;
                let row: Vec<u8> = d[start..].to_vec();
                d.extend(row);
            }
            _ => {
                for _ in 0..rng.below(8) + 1 {
                    d.push(rng.below(24) as u8);
                }
            }
        }
    }
    d.truncate(n);
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_codec_round_trips() {
        let d = synthetic(5000, 3);
        for codec in [Codec::Stored, Codec::Rle, Codec::Lz, Codec::Huff] {
            for w in [256, 4096] {
                let p = pack(&d, codec, w);
                assert_eq!(unpack(&p).unwrap().0, d, "{codec:?} window {w}");
            }
        }
        for edge in [vec![], vec![7u8], vec![9u8; 1000]] {
            for codec in [Codec::Rle, Codec::Lz, Codec::Huff] {
                assert_eq!(unpack(&pack(&edge, codec, 256)).unwrap().0, edge);
            }
        }
    }

    #[test]
    fn compressible_data_shrinks() {
        let d = synthetic(4000, 1);
        let rows = bench(&d, 256, 29780).unwrap();
        let lz = rows.iter().find(|r| r.codec == Codec::Lz).unwrap();
        assert!(lz.ratio < 0.6, "lz ratio {}", lz.ratio);
        assert!(rows.iter().all(|r| r.roundtrip_ok));
    }

    #[test]
    fn huffman_lengths_are_limited_and_complete() {
        // Fibonacci-like frequencies force very deep trees without limiting.
        let mut d = Vec::new();
        let (mut a, mut b) = (1usize, 1usize);
        for s in 0..24u8 {
            d.extend(std::iter::repeat_n(s, a));
            (a, b) = (b, a + b);
        }
        let lens = huff_lengths(&d);
        assert!(lens.iter().all(|l| *l <= MAX_BITS));
        let kraft: f64 = lens
            .iter()
            .filter(|l| **l > 0)
            .map(|l| 0.5f64.powi(*l as i32))
            .sum();
        assert!(kraft <= 1.0 + 1e-9);
        assert!(unpack(b"XX").is_err());
    }
}
