//! Non-cryptographic hashes used for asset IDs and content hashing:
//! FNV-1a (32/64) and from-scratch XXH32 / XXH64 (spec-compatible).

#[inline]
pub fn fnv1a32(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[inline]
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

const P32_1: u32 = 0x9E37_79B1;
const P32_2: u32 = 0x85EB_CA77;
const P32_3: u32 = 0xC2B2_AE3D;
const P32_4: u32 = 0x27D4_EB2F;
const P32_5: u32 = 0x1656_67B1;

#[inline(always)]
fn rd32(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

#[inline(always)]
fn rd64(d: &[u8], i: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[i..i + 8]);
    u64::from_le_bytes(b)
}

#[inline(always)]
fn r32(acc: u32, input: u32) -> u32 {
    acc.wrapping_add(input.wrapping_mul(P32_2))
        .rotate_left(13)
        .wrapping_mul(P32_1)
}

pub fn xxh32(d: &[u8], seed: u32) -> u32 {
    let len = d.len();
    let mut i = 0;
    let mut h = if len >= 16 {
        let mut v = [
            seed.wrapping_add(P32_1).wrapping_add(P32_2),
            seed.wrapping_add(P32_2),
            seed,
            seed.wrapping_sub(P32_1),
        ];
        while i + 16 <= len {
            for (k, vk) in v.iter_mut().enumerate() {
                *vk = r32(*vk, rd32(d, i + 4 * k));
            }
            i += 16;
        }
        v[0].rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18))
    } else {
        seed.wrapping_add(P32_5)
    };
    h = h.wrapping_add(len as u32);
    while i + 4 <= len {
        h = h
            .wrapping_add(rd32(d, i).wrapping_mul(P32_3))
            .rotate_left(17)
            .wrapping_mul(P32_4);
        i += 4;
    }
    while i < len {
        h = h
            .wrapping_add((d[i] as u32).wrapping_mul(P32_5))
            .rotate_left(11)
            .wrapping_mul(P32_1);
        i += 1;
    }
    h ^= h >> 15;
    h = h.wrapping_mul(P32_2);
    h ^= h >> 13;
    h = h.wrapping_mul(P32_3);
    h ^ (h >> 16)
}

const P64_1: u64 = 0x9E37_79B1_85EB_CA87;
const P64_2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P64_3: u64 = 0x1656_67B1_9E37_79F9;
const P64_4: u64 = 0x85EB_CA77_C2B2_AE63;
const P64_5: u64 = 0x27D4_EB2F_1656_67C5;

#[inline(always)]
fn r64(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P64_2))
        .rotate_left(31)
        .wrapping_mul(P64_1)
}

#[inline(always)]
fn merge64(acc: u64, v: u64) -> u64 {
    (acc ^ r64(0, v)).wrapping_mul(P64_1).wrapping_add(P64_4)
}

pub fn xxh64(d: &[u8], seed: u64) -> u64 {
    let len = d.len();
    let mut i = 0;
    let mut h = if len >= 32 {
        let mut v = [
            seed.wrapping_add(P64_1).wrapping_add(P64_2),
            seed.wrapping_add(P64_2),
            seed,
            seed.wrapping_sub(P64_1),
        ];
        while i + 32 <= len {
            for (k, vk) in v.iter_mut().enumerate() {
                *vk = r64(*vk, rd64(d, i + 8 * k));
            }
            i += 32;
        }
        let mut h = v[0]
            .rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18));
        for vk in v {
            h = merge64(h, vk);
        }
        h
    } else {
        seed.wrapping_add(P64_5)
    };
    h = h.wrapping_add(len as u64);
    while i + 8 <= len {
        h ^= r64(0, rd64(d, i));
        h = h.rotate_left(27).wrapping_mul(P64_1).wrapping_add(P64_4);
        i += 8;
    }
    if i + 4 <= len {
        h ^= (rd32(d, i) as u64).wrapping_mul(P64_1);
        h = h.rotate_left(23).wrapping_mul(P64_2).wrapping_add(P64_3);
        i += 4;
    }
    while i < len {
        h ^= (d[i] as u64).wrapping_mul(P64_5);
        h = h.rotate_left(11).wrapping_mul(P64_1);
        i += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P64_2);
    h ^= h >> 29;
    h = h.wrapping_mul(P64_3);
    h ^ (h >> 32)
}

/// A selectable hash function, truncated to `bits` (1..=64) for collision studies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
pub enum HashKind {
    Fnv32,
    Fnv64,
    Xxh32,
    Xxh64,
}

impl HashKind {
    pub fn native_bits(self) -> u32 {
        match self {
            HashKind::Fnv32 | HashKind::Xxh32 => 32,
            _ => 64,
        }
    }
    #[inline]
    pub fn hash(self, d: &[u8]) -> u64 {
        match self {
            HashKind::Fnv32 => fnv1a32(d) as u64,
            HashKind::Fnv64 => fnv1a64(d),
            HashKind::Xxh32 => xxh32(d, 0) as u64,
            HashKind::Xxh64 => xxh64(d, 0),
        }
    }
}

/// std `Hasher` adapter for FNV-1a 64 (for `HashMap` comparisons).
#[derive(Default, Clone, Copy)]
pub struct Fnv64Hasher(u64);

impl std::hash::Hasher for Fnv64Hasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xCBF2_9CE4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        self.0 = h;
    }
}

/// Multiply-xorshift hasher for integer keys (e.g. packed `u64` ids). Much
/// cheaper than SipHash; not DoS-resistant, which is fine for in-engine tables.
#[derive(Default, Clone, Copy)]
pub struct U64Hasher(u64);

impl std::hash::Hasher for U64Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        let h = self.0.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^ (h >> 32)
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.0 ^= v;
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 << 32) ^ v as u64;
    }
}

pub type FastMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<U64Hasher>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_known_vectors() {
        assert_eq!(fnv1a32(b""), 0x811C_9DC5);
        assert_eq!(fnv1a32(b"a"), 0xE40C_292C);
        assert_eq!(fnv1a64(b"a"), 0xAF63_DC4C_8601_EC8C);
    }

    #[test]
    fn xxh_known_vectors() {
        assert_eq!(xxh32(b"", 0), 0x02CC_5D05);
        assert_eq!(xxh64(b"", 0), 0xEF46_DB37_51D8_E999);
        assert_eq!(xxh64(b"a", 0), 0xD24E_C4F1_A98C_6E5B);
        assert_eq!(xxh32(b"abc", 0), 0x32D1_53FF);
        assert_eq!(xxh64(b"abc", 0), 0x44BC_2CF5_AD77_0999);
        let long = b"Nobody inspects the spammish repetition";
        assert_eq!(xxh64(long, 0), 0xFBCE_A83C_8A37_8BF1);
        assert_eq!(xxh32(long, 0), 0xE229_3B2F);
    }
}
