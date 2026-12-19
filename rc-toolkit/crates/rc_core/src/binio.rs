//! Little-endian binary reader/writer shared by every RC file format.
//!
//! Layout convention for top-level files:
//! `magic[4] | version u16 | payload ... | crc32(magic..payload) u32`.

use crate::fixed::Fx;
use crate::math::V2;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BinError {
    #[error("unexpected end of data at byte {at} (needed {need} more bytes)")]
    UnexpectedEof { at: usize, need: usize },
    #[error("bad magic: expected {expected:?}, found {found:?}")]
    BadMagic { expected: [u8; 4], found: [u8; 4] },
    #[error("unsupported {what} version {found} (this build supports {supported})")]
    UnsupportedVersion {
        what: &'static str,
        found: u16,
        supported: u16,
    },
    #[error("checksum mismatch: stored {stored:#010x}, computed {computed:#010x} (file is corrupt or truncated)")]
    Checksum { stored: u32, computed: u32 },
    #[error("invalid UTF-8 string at byte {at}")]
    InvalidUtf8 { at: usize },
    #[error("invalid {what} value {value}")]
    InvalidEnum { what: &'static str, value: u64 },
    #[error("varint overflow at byte {at}")]
    VarintOverflow { at: usize },
    #[error("{0}")]
    Invalid(String),
}

#[derive(Default, Debug, Clone)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_capacity(n: usize) -> Self {
        Writer {
            buf: Vec::with_capacity(n),
        }
    }
    pub fn header(magic: &[u8; 4], version: u16) -> Self {
        let mut w = Writer::with_capacity(4096);
        w.bytes(magic);
        w.u16(version);
        w
    }
    #[inline]
    pub fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    #[inline]
    pub fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }
    #[inline]
    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    #[inline]
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    #[inline]
    pub fn i32(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }
    #[inline]
    pub fn f32(&mut self, v: f32) {
        self.bytes(&v.to_le_bytes());
    }
    #[inline]
    pub fn fx(&mut self, v: Fx) {
        self.i32(v.0);
    }
    #[inline]
    pub fn v2(&mut self, v: V2) {
        self.fx(v.x);
        self.fx(v.y);
    }
    /// u16 length-prefixed UTF-8 string (truncated at 65535 bytes on a char boundary).
    pub fn str(&mut self, s: &str) {
        let mut end = s.len().min(u16::MAX as usize);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16);
        self.bytes(&s.as_bytes()[..end]);
    }
    /// LEB128 unsigned varint.
    pub fn varint(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                self.u8(byte);
                return;
            }
            self.u8(byte | 0x80);
        }
    }
    /// ZigZag-encoded signed varint.
    pub fn svarint(&mut self, v: i64) {
        self.varint(((v << 1) ^ (v >> 63)) as u64);
    }
    /// Appends the CRC32 footer and returns the finished buffer.
    pub fn finish_with_crc(mut self) -> Vec<u8> {
        let crc = crc32fast::hash(&self.buf);
        self.u32(crc);
        self.buf
    }
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    /// Verifies the CRC footer and magic/version, returning a reader over the
    /// payload (positioned just after the version field) and the version.
    pub fn open_checked(
        data: &'a [u8],
        magic: &[u8; 4],
        what: &'static str,
        max_version: u16,
    ) -> Result<(Reader<'a>, u16), BinError> {
        if data.len() < 10 {
            return Err(BinError::UnexpectedEof {
                at: data.len(),
                need: 10 - data.len(),
            });
        }
        let found: [u8; 4] = data[..4].try_into().expect("len checked");
        if &found != magic {
            return Err(BinError::BadMagic {
                expected: *magic,
                found,
            });
        }
        let (body, footer) = data.split_at(data.len() - 4);
        let stored = u32::from_le_bytes(footer.try_into().expect("len 4"));
        let computed = crc32fast::hash(body);
        if stored != computed {
            return Err(BinError::Checksum { stored, computed });
        }
        let mut r = Reader::new(body);
        r.pos = 4;
        let version = r.u16()?;
        if version == 0 || version > max_version {
            return Err(BinError::UnsupportedVersion {
                what,
                found: version,
                supported: max_version,
            });
        }
        Ok((r, version))
    }

    #[inline]
    pub fn position(&self) -> usize {
        self.pos
    }
    #[inline]
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], BinError> {
        if self.remaining() < n {
            return Err(BinError::UnexpectedEof {
                at: self.pos,
                need: n - self.remaining(),
            });
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    #[inline]
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], BinError> {
        Ok(self.take(N)?.try_into().expect("exact length"))
    }
    #[inline]
    pub fn u8(&mut self) -> Result<u8, BinError> {
        Ok(self.take(1)?[0])
    }
    #[inline]
    pub fn u16(&mut self) -> Result<u16, BinError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    #[inline]
    pub fn u32(&mut self) -> Result<u32, BinError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    #[inline]
    pub fn u64(&mut self) -> Result<u64, BinError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    #[inline]
    pub fn i32(&mut self) -> Result<i32, BinError> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    #[inline]
    pub fn f32(&mut self) -> Result<f32, BinError> {
        Ok(f32::from_le_bytes(self.arr()?))
    }
    #[inline]
    pub fn fx(&mut self) -> Result<Fx, BinError> {
        Ok(Fx(self.i32()?))
    }
    #[inline]
    pub fn v2(&mut self) -> Result<V2, BinError> {
        Ok(V2::new(self.fx()?, self.fx()?))
    }
    pub fn str(&mut self) -> Result<String, BinError> {
        let len = self.u16()? as usize;
        let at = self.pos;
        let b = self.take(len)?;
        String::from_utf8(b.to_vec()).map_err(|_| BinError::InvalidUtf8 { at })
    }
    pub fn varint(&mut self) -> Result<u64, BinError> {
        let at = self.pos;
        let mut out = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            out |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(out);
            }
        }
        Err(BinError::VarintOverflow { at })
    }
    pub fn svarint(&mut self) -> Result<i64, BinError> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }
    /// Reads a count and rejects values that could not possibly fit in the
    /// remaining bytes — protects against allocation bombs in corrupt files.
    pub fn count(&mut self, min_item_size: usize) -> Result<usize, BinError> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min_item_size.max(1)) > self.remaining() {
            return Err(BinError::Invalid(format!(
                "declared count {n} exceeds remaining {} bytes at {}",
                self.remaining(),
                self.pos
            )));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_crc() {
        let mut w = Writer::header(b"TEST", 1);
        w.str("héllo");
        w.varint(300);
        w.svarint(-12345);
        w.fx(Fx::from_f64(-1.5));
        let bytes = w.finish_with_crc();
        let (mut r, v) = Reader::open_checked(&bytes, b"TEST", "test", 1).unwrap();
        assert_eq!(v, 1);
        assert_eq!(r.str().unwrap(), "héllo");
        assert_eq!(r.varint().unwrap(), 300);
        assert_eq!(r.svarint().unwrap(), -12345);
        assert_eq!(r.fx().unwrap(), Fx::from_f64(-1.5));
        assert!(r.is_empty());

        let mut corrupt = bytes.clone();
        corrupt[7] ^= 0xFF;
        assert!(matches!(
            Reader::open_checked(&corrupt, b"TEST", "test", 1),
            Err(BinError::Checksum { .. })
        ));
    }
}
