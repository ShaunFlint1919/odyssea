//! `lvx-vox-compress`: voxel chunk compression benchmark with verified round trips.
//!
//! Codecs (all lossless, all decoded and compared against the input):
//! * `raw` — one byte per voxel (baseline).
//! * `rle` — (value, LEB128 run length) pairs in storage order (x, then z, then y).
//! * `palette` — palette of distinct ids + fixed-width indices packed into u64 words
//!   (entries never straddle a word, as in modern block-storage formats).
//! * `octree` — sparse voxel octree over the padded power-of-two cube, pre-order: a leaf
//!   is the block id byte (< 0x80), a branch is `0xFF` followed by its 8 children;
//!   uniform subtrees collapse bottom-up, so encoding is a single O(n) pass.
//! * `deflate` — zlib of the raw bytes; `rle+deflate` — zlib of the RLE stream.

use serde::Serialize;

use crate::common::{bench_best, deflate, inflate, Chunk, LvxError, Result};

pub const CODECS: [&str; 6] = ["raw", "rle", "palette", "octree", "deflate", "rle+deflate"];

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let b = *data
            .get(*pos)
            .ok_or_else(|| LvxError::Parse("truncated varint".into()))?;
        *pos += 1;
        v |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
        if shift > 63 {
            return Err(LvxError::Parse("varint overflow".into()));
        }
    }
}

pub fn rle_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let v = data[i];
        let mut j = i + 1;
        while j < data.len() && data[j] == v {
            j += 1;
        }
        out.push(v);
        put_varint(&mut out, (j - i) as u64);
        i = j;
    }
    out
}

pub fn rle_decode(data: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(n);
    let mut pos = 0;
    while pos < data.len() {
        let v = data[pos];
        pos += 1;
        let run = get_varint(data, &mut pos)? as usize;
        if out.len() + run > n {
            return Err(LvxError::Parse("RLE overruns the chunk".into()));
        }
        out.resize(out.len() + run, v);
    }
    Ok(out)
}

/// Palette + bit packing: `[n][palette..n][bits][u64 LE words..]`.
pub fn palette_encode(data: &[u8]) -> Vec<u8> {
    let mut present = [false; 256];
    for &b in data {
        present[b as usize] = true;
    }
    let palette: Vec<u8> = (0..=255u8).filter(|&b| present[b as usize]).collect();
    let mut index = [0u8; 256];
    for (i, &b) in palette.iter().enumerate() {
        index[b as usize] = i as u8;
    }
    let bits = if palette.len() <= 1 {
        0
    } else {
        usize::BITS - (palette.len() - 1).leading_zeros()
    } as usize;
    let mut out = vec![palette.len() as u8];
    out.extend_from_slice(&palette);
    out.push(bits as u8);
    if bits == 0 {
        return out;
    }
    let per = 64 / bits;
    for chunk in data.chunks(per) {
        let mut w = 0u64;
        for (k, &b) in chunk.iter().enumerate() {
            w |= (index[b as usize] as u64) << (k * bits);
        }
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

pub fn palette_decode(data: &[u8], n: usize) -> Result<Vec<u8>> {
    let bad = || LvxError::Parse("truncated palette stream".into());
    let np = *data.first().ok_or_else(bad)? as usize;
    let np = if np == 0 && data.len() > 1 { 256 } else { np };
    let palette = data.get(1..1 + np).ok_or_else(bad)?;
    let bits = *data.get(1 + np).ok_or_else(bad)? as usize;
    if bits == 0 {
        return Ok(vec![*palette.first().ok_or_else(bad)?; n]);
    }
    let per = 64 / bits;
    let mask = (1u64 << bits) - 1;
    let words = &data[2 + np..];
    if words.len() < n.div_ceil(per) * 8 {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(n);
    for wb in words.chunks_exact(8) {
        let mut w = u64::from_le_bytes([wb[0], wb[1], wb[2], wb[3], wb[4], wb[5], wb[6], wb[7]]);
        for _ in 0..per.min(n - out.len()) {
            let i = (w & mask) as usize;
            out.push(
                *palette
                    .get(i)
                    .ok_or_else(|| LvxError::Parse("palette index out of range".into()))?,
            );
            w >>= bits;
        }
    }
    Ok(out)
}

fn octree_side(c: &Chunk) -> usize {
    c.sx.max(c.sy).max(c.sz).next_power_of_two()
}

/// Sparse voxel octree encoding (cells outside the chunk count as air).
pub fn octree_encode(c: &Chunk) -> Vec<u8> {
    fn node(c: &Chunk, x: usize, y: usize, z: usize, s: usize, out: &mut Vec<u8>) -> Option<u8> {
        if s == 1 {
            let v = c.get(x as i64, y as i64, z as i64);
            out.push(v);
            return Some(v);
        }
        if x >= c.sx || y >= c.sy || z >= c.sz {
            out.push(0);
            return Some(0);
        }
        let start = out.len();
        out.push(0xFF);
        let h = s / 2;
        let mut uniform: Option<Option<u8>> = None;
        for k in 0..8 {
            let r = node(
                c,
                x + (k & 1) * h,
                y + (k >> 1 & 1) * h,
                z + (k >> 2) * h,
                h,
                out,
            );
            uniform = match uniform {
                None => Some(r),
                Some(u) if u == r => Some(u),
                _ => Some(None),
            };
        }
        if let Some(Some(v)) = uniform {
            out.truncate(start);
            out.push(v);
            return Some(v);
        }
        None
    }
    let mut out = Vec::new();
    node(c, 0, 0, 0, octree_side(c), &mut out);
    out
}

pub fn octree_decode(data: &[u8], like: &Chunk) -> Result<Vec<u8>> {
    fn node(
        data: &[u8],
        pos: &mut usize,
        c: &mut Chunk,
        x: usize,
        y: usize,
        z: usize,
        s: usize,
    ) -> Result<()> {
        let tag = *data
            .get(*pos)
            .ok_or_else(|| LvxError::Parse("truncated octree".into()))?;
        *pos += 1;
        if tag != 0xFF {
            for yy in y..(y + s).min(c.sy) {
                for zz in z..(z + s).min(c.sz) {
                    if x < c.sx {
                        let a = c.idx(x, yy, zz);
                        let b = c.idx((x + s).min(c.sx) - 1, yy, zz);
                        c.blocks[a..=b].fill(tag);
                    }
                }
            }
            return Ok(());
        }
        if s == 1 {
            return Err(LvxError::Parse("octree branch at a unit cell".into()));
        }
        let h = s / 2;
        for k in 0..8 {
            node(
                data,
                pos,
                c,
                x + (k & 1) * h,
                y + (k >> 1 & 1) * h,
                z + (k >> 2) * h,
                h,
            )?;
        }
        Ok(())
    }
    let mut c = Chunk::new(like.sx, like.sy, like.sz);
    let mut pos = 0;
    node(data, &mut pos, &mut c, 0, 0, 0, octree_side(like))?;
    Ok(c.blocks)
}

pub fn encode(codec: &str, c: &Chunk) -> Result<Vec<u8>> {
    Ok(match codec {
        "raw" => c.blocks.clone(),
        "rle" => rle_encode(&c.blocks),
        "palette" => palette_encode(&c.blocks),
        "octree" => octree_encode(c),
        "deflate" => deflate(&c.blocks, false),
        "rle+deflate" => deflate(&rle_encode(&c.blocks), false),
        _ => return Err(LvxError::Invalid(format!("unknown codec {codec:?}"))),
    })
}

pub fn decode(codec: &str, data: &[u8], like: &Chunk) -> Result<Vec<u8>> {
    let n = like.len();
    match codec {
        "raw" => Ok(data.to_vec()),
        "rle" => rle_decode(data, n),
        "palette" => palette_decode(data, n),
        "octree" => octree_decode(data, like),
        "deflate" => inflate(data, false),
        "rle+deflate" => rle_decode(&inflate(data, false)?, n),
        _ => Err(LvxError::Invalid(format!("unknown codec {codec:?}"))),
    }
}

#[derive(Debug, Serialize)]
pub struct CodecResult {
    pub codec: &'static str,
    pub bytes: usize,
    pub ratio: f64,
    pub bits_per_voxel: f64,
    pub roundtrip_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encode_us: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_us: Option<f64>,
}

/// Run every codec; timing is skipped when `iters == 0` (fully deterministic output).
pub fn bench(c: &Chunk, iters: usize) -> Result<Vec<CodecResult>> {
    let mut out = Vec::new();
    for codec in CODECS {
        let enc = encode(codec, c)?;
        let ok = decode(codec, &enc, c)
            .map(|d| d == c.blocks)
            .unwrap_or(false);
        let (mut e_us, mut d_us) = (None, None);
        if iters > 0 {
            e_us = Some(
                (bench_best(iters, 0.02, || drop(std::hint::black_box(encode(codec, c)))) * 1e7)
                    .round()
                    / 10.0,
            );
            d_us = Some(
                (bench_best(iters, 0.02, || {
                    drop(std::hint::black_box(decode(codec, &enc, c)))
                }) * 1e7)
                    .round()
                    / 10.0,
            );
        }
        let r = |v: f64| (v * 1000.0).round() / 1000.0;
        out.push(CodecResult {
            codec,
            bytes: enc.len(),
            ratio: r(c.len() as f64 / enc.len().max(1) as f64),
            bits_per_voxel: r(enc.len() as f64 * 8.0 / c.len() as f64),
            roundtrip_ok: ok,
            encode_us: e_us,
            decode_us: d_us,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{block, Rng};

    fn chunks() -> Vec<Chunk> {
        let mut v = vec![Chunk::new(5, 3, 7)];
        let mut solid = Chunk::new(8, 8, 8);
        solid.blocks.fill(block::STONE);
        v.push(solid);
        let mut r = Rng::new(1);
        let mut noisy = Chunk::new(9, 6, 5);
        noisy.blocks.iter_mut().for_each(|b| *b = r.below(13) as u8);
        v.push(noisy);
        v.push(crate::vox_gen::generate(
            &crate::vox_gen::GenParams {
                size: 16,
                height: 32,
                sea_level: 12,
                ..Default::default()
            },
            0,
            0,
        ));
        v
    }

    #[test]
    fn all_codecs_roundtrip() {
        for c in chunks() {
            for codec in CODECS {
                let e = encode(codec, &c).unwrap();
                assert_eq!(
                    decode(codec, &e, &c).unwrap(),
                    c.blocks,
                    "{codec} on {}x{}x{}",
                    c.sx,
                    c.sy,
                    c.sz
                );
            }
        }
    }

    #[test]
    fn uniform_chunks_compress_to_almost_nothing() {
        let mut c = Chunk::new(16, 16, 16);
        c.blocks.fill(block::STONE);
        assert_eq!(octree_encode(&c), vec![block::STONE]);
        assert_eq!(palette_encode(&c.blocks).len(), 3);
        assert!(rle_encode(&c.blocks).len() <= 3);
        let res = bench(&c, 0).unwrap();
        assert!(res.iter().all(|r| r.roundtrip_ok && r.encode_us.is_none()));
    }
}
