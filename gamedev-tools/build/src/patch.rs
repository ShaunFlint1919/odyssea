//! `ship-patch`: binary patch generator / applier.
//!
//! rsync-style block matching: the old file is indexed by a Rabin–Karp
//! rolling hash per fixed block; the new file is scanned with the rolling
//! hash, candidate matches are byte-verified and extended in both
//! directions. The op stream (COPY/INSERT, LEB128 varints) is deflated and
//! framed with lengths and hashes of both files, so applying against the
//! wrong source or producing a corrupt output is detected.

use std::collections::HashMap;
use std::io::{Read, Write};

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::Serialize;

use crate::common::{hash64, FxBuild};

pub const MAGIC: &[u8; 8] = b"GDTPATCH";
pub const FORMAT_VERSION: u8 = 1;
const ROLL_BASE: u64 = 0x0100_0000_01b3;
const HEADER_LEN: usize = 8 + 1 + 8 * 4 + 4;

#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    #[error("source mismatch: patch expects {expected_len} bytes / hash {expected_hash:016x}, got {actual_len} bytes / hash {actual_hash:016x}")]
    SourceMismatch {
        expected_len: u64,
        expected_hash: u64,
        actual_len: u64,
        actual_hash: u64,
    },
    #[error("output verification failed: expected hash {expected:016x}, got {actual:016x}")]
    OutputMismatch { expected: u64, actual: u64 },
    #[error("corrupt patch: {0}")]
    Corrupt(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    Copy { offset: u64, len: u64 },
    Insert(Vec<u8>),
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PatchStats {
    pub old_size: u64,
    pub new_size: u64,
    pub block_size: u32,
    pub copy_ops: usize,
    pub insert_ops: usize,
    pub copied_bytes: u64,
    pub inserted_bytes: u64,
    pub patch_size: u64,
    pub full_download_size: u64,
    pub savings_percent: f64,
}

/// Rolling polynomial hash of a window.
fn window_hash(w: &[u8]) -> u64 {
    w.iter().fold(0u64, |h, &b| {
        h.wrapping_mul(ROLL_BASE).wrapping_add(u64::from(b) + 1)
    })
}

fn pow_base(n: usize) -> u64 {
    (0..n).fold(1u64, |p, _| p.wrapping_mul(ROLL_BASE))
}

fn push_op(ops: &mut Vec<PatchOp>, op: PatchOp) {
    match (ops.last_mut(), op) {
        (Some(PatchOp::Copy { offset, len }), PatchOp::Copy { offset: o, len: l })
            if *offset + *len == o =>
        {
            *len += l;
        }
        (Some(PatchOp::Insert(buf)), PatchOp::Insert(b)) => buf.extend_from_slice(&b),
        (_, op) => {
            let empty = matches!(&op, PatchOp::Insert(b) if b.is_empty())
                || matches!(&op, PatchOp::Copy { len: 0, .. });
            if !empty {
                ops.push(op);
            }
        }
    }
}

/// Computes the op list transforming `old` into `new`.
pub fn diff(old: &[u8], new: &[u8], block: usize) -> Vec<PatchOp> {
    let block = block.max(4);
    let mut index: HashMap<u64, Vec<usize>, FxBuild> = HashMap::default();
    let mut off = 0;
    while off + block <= old.len() {
        index
            .entry(window_hash(&old[off..off + block]))
            .or_default()
            .push(off);
        off += block;
    }
    let mut ops = Vec::new();
    let mut lit_start = 0usize;
    let mut pos = 0usize;
    let top = pow_base(block - 1);
    let mut h = if new.len() >= block {
        window_hash(&new[..block])
    } else {
        0
    };
    while pos + block <= new.len() {
        let found = index.get(&h).and_then(|cands| {
            cands
                .iter()
                .copied()
                .find(|&o| old[o..o + block] == new[pos..pos + block])
        });
        if let Some(o) = found {
            // extend forward
            let mut len = block;
            while pos + len < new.len() && o + len < old.len() && new[pos + len] == old[o + len] {
                len += 1;
            }
            // extend backward into pending literal bytes
            let (mut s_new, mut s_old) = (pos, o);
            while s_new > lit_start && s_old > 0 && new[s_new - 1] == old[s_old - 1] {
                s_new -= 1;
                s_old -= 1;
            }
            push_op(&mut ops, PatchOp::Insert(new[lit_start..s_new].to_vec()));
            push_op(
                &mut ops,
                PatchOp::Copy {
                    offset: s_old as u64,
                    len: (pos + len - s_new) as u64,
                },
            );
            pos += len;
            lit_start = pos;
            if pos + block <= new.len() {
                h = window_hash(&new[pos..pos + block]);
            }
        } else {
            if pos + block < new.len() {
                let out = u64::from(new[pos]) + 1;
                let inn = u64::from(new[pos + block]) + 1;
                h = h
                    .wrapping_sub(out.wrapping_mul(top))
                    .wrapping_mul(ROLL_BASE)
                    .wrapping_add(inn);
            }
            pos += 1;
        }
    }
    push_op(&mut ops, PatchOp::Insert(new[lit_start..].to_vec()));
    ops
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64, PatchError> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf
            .get(*pos)
            .ok_or_else(|| PatchError::Corrupt("truncated varint".into()))?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(PatchError::Corrupt("varint too long".into()))
}

/// Serializes ops into a framed, deflated patch.
pub fn encode(old: &[u8], new: &[u8], ops: &[PatchOp], block: u32) -> Vec<u8> {
    let mut stream = Vec::new();
    for op in ops {
        match op {
            PatchOp::Copy { offset, len } => {
                stream.push(0);
                put_varint(&mut stream, *offset);
                put_varint(&mut stream, *len);
            }
            PatchOp::Insert(b) => {
                stream.push(1);
                put_varint(&mut stream, b.len() as u64);
                stream.extend_from_slice(b);
            }
        }
    }
    stream.push(2);
    let mut out = Vec::with_capacity(HEADER_LEN + stream.len() / 2);
    out.extend_from_slice(MAGIC);
    out.push(FORMAT_VERSION);
    for v in [old.len() as u64, hash64(old), new.len() as u64, hash64(new)] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&deflate(&stream));
    out
}

/// Deflates bytes at the best compression level.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    // writing to a Vec cannot fail
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

/// Length of [`deflate`]`(data)` without keeping the compressed bytes.
pub fn deflated_len(data: &[u8]) -> u64 {
    struct Count(u64);
    impl Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len() as u64;
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut enc = DeflateEncoder::new(Count(0), Compression::best());
    let _ = enc.write_all(data);
    enc.finish().map(|c| c.0).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchHeader {
    pub old_len: u64,
    pub old_hash: String,
    pub new_len: u64,
    pub new_hash: String,
    pub block_size: u32,
}

fn header_raw(patch: &[u8]) -> Result<(u64, u64, u64, u64, u32), PatchError> {
    if patch.len() < HEADER_LEN || &patch[..8] != MAGIC {
        return Err(PatchError::Corrupt("bad magic".into()));
    }
    if patch[8] != FORMAT_VERSION {
        return Err(PatchError::Corrupt(format!(
            "unsupported version {}",
            patch[8]
        )));
    }
    let u = |i: usize| {
        let s = 9 + i * 8;
        u64::from_le_bytes(patch[s..s + 8].try_into().unwrap_or([0; 8]))
    };
    let block = u32::from_le_bytes(patch[41..45].try_into().unwrap_or([0; 4]));
    Ok((u(0), u(1), u(2), u(3), block))
}

/// Reads the patch header.
pub fn header(patch: &[u8]) -> Result<PatchHeader, PatchError> {
    let (ol, oh, nl, nh, b) = header_raw(patch)?;
    Ok(PatchHeader {
        old_len: ol,
        old_hash: format!("{oh:016x}"),
        new_len: nl,
        new_hash: format!("{nh:016x}"),
        block_size: b,
    })
}

/// Decodes the op list from a patch (no source verification).
pub fn decode_ops(patch: &[u8]) -> Result<Vec<PatchOp>, PatchError> {
    header_raw(patch)?;
    let mut stream = Vec::new();
    DeflateDecoder::new(&patch[HEADER_LEN..])
        .read_to_end(&mut stream)
        .map_err(|e| PatchError::Corrupt(format!("inflate: {e}")))?;
    let mut ops = Vec::new();
    let mut pos = 0;
    loop {
        let tag = *stream
            .get(pos)
            .ok_or_else(|| PatchError::Corrupt("missing END op".into()))?;
        pos += 1;
        match tag {
            0 => {
                let offset = get_varint(&stream, &mut pos)?;
                let len = get_varint(&stream, &mut pos)?;
                ops.push(PatchOp::Copy { offset, len });
            }
            1 => {
                let len = get_varint(&stream, &mut pos)? as usize;
                let end = pos
                    .checked_add(len)
                    .filter(|&e| e <= stream.len())
                    .ok_or_else(|| PatchError::Corrupt("insert past end".into()))?;
                ops.push(PatchOp::Insert(stream[pos..end].to_vec()));
                pos = end;
            }
            2 => return Ok(ops),
            t => return Err(PatchError::Corrupt(format!("unknown op tag {t}"))),
        }
    }
}

/// Applies a patch to `old`, verifying source and output hashes.
pub fn apply(old: &[u8], patch: &[u8]) -> Result<Vec<u8>, PatchError> {
    let (ol, oh, nl, nh, _) = header_raw(patch)?;
    let actual_hash = hash64(old);
    if ol != old.len() as u64 || oh != actual_hash {
        return Err(PatchError::SourceMismatch {
            expected_len: ol,
            expected_hash: oh,
            actual_len: old.len() as u64,
            actual_hash,
        });
    }
    let ops = decode_ops(patch)?;
    let mut out = Vec::with_capacity(usize::try_from(nl).unwrap_or(0));
    for op in ops {
        match op {
            PatchOp::Copy { offset, len } => {
                let s =
                    usize::try_from(offset).map_err(|_| PatchError::Corrupt("offset".into()))?;
                let e = s
                    .checked_add(
                        usize::try_from(len).map_err(|_| PatchError::Corrupt("len".into()))?,
                    )
                    .filter(|&e| e <= old.len())
                    .ok_or_else(|| PatchError::Corrupt("copy out of range".into()))?;
                out.extend_from_slice(&old[s..e]);
            }
            PatchOp::Insert(b) => out.extend_from_slice(&b),
        }
    }
    let actual = hash64(&out);
    if out.len() as u64 != nl || actual != nh {
        return Err(PatchError::OutputMismatch {
            expected: nh,
            actual,
        });
    }
    Ok(out)
}

/// Builds a patch and its statistics.
pub fn make(old: &[u8], new: &[u8], block: u32) -> (Vec<u8>, PatchStats) {
    let ops = diff(old, new, block as usize);
    let patch = encode(old, new, &ops, block);
    let mut st = PatchStats {
        old_size: old.len() as u64,
        new_size: new.len() as u64,
        block_size: block,
        patch_size: patch.len() as u64,
        full_download_size: deflated_len(new),
        ..Default::default()
    };
    for op in &ops {
        match op {
            PatchOp::Copy { len, .. } => {
                st.copy_ops += 1;
                st.copied_bytes += len;
            }
            PatchOp::Insert(b) => {
                st.insert_ops += 1;
                st.inserted_bytes += b.len() as u64;
            }
        }
    }
    if st.full_download_size > 0 {
        st.savings_percent = 100.0 * (1.0 - st.patch_size as f64 / st.full_download_size as f64);
    }
    (patch, st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (x >> 33) as u8
            })
            .collect()
    }

    #[test]
    fn roundtrip_with_edits() {
        let old = data(20_000, 1);
        let mut new = old.clone();
        new.splice(5000..5000, data(300, 2));
        new.drain(12_000..12_500);
        new[15_000] ^= 0xff;
        new.extend(data(700, 3));
        let (patch, st) = make(&old, &new, 256);
        assert_eq!(apply(&old, &patch).unwrap(), new);
        assert!(st.patch_size < st.full_download_size / 4, "{st:?}");
        assert!(st.copied_bytes > 18_000);
    }

    #[test]
    fn detects_wrong_source_and_corruption() {
        let old = data(4096, 7);
        let new = data(4096, 8);
        let (patch, _) = make(&old, &new, 64);
        let mut wrong = old.clone();
        wrong[0] ^= 1;
        assert!(matches!(
            apply(&wrong, &patch),
            Err(PatchError::SourceMismatch { .. })
        ));
        let mut bad = patch.clone();
        bad[0] = b'X';
        assert!(matches!(apply(&old, &bad), Err(PatchError::Corrupt(_))));
        assert_eq!(apply(&old, &patch).unwrap(), new);
    }

    #[test]
    fn edge_cases_and_varints() {
        for (o, n) in [
            (vec![], b"hello".to_vec()),
            (b"hello".to_vec(), vec![]),
            (vec![], vec![]),
        ] {
            let (p, _) = make(&o, &n, 16);
            assert_eq!(apply(&o, &p).unwrap(), n);
        }
        let mut buf = Vec::new();
        put_varint(&mut buf, 300);
        put_varint(&mut buf, u64::MAX);
        let mut pos = 0;
        assert_eq!(get_varint(&buf, &mut pos).unwrap(), 300);
        assert_eq!(get_varint(&buf, &mut pos).unwrap(), u64::MAX);
    }
}
