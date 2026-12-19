//! String interning (one contiguous byte arena + open-addressing id table)
//! and hashed-ID collision analysis for asset/name lists.

use crate::common::Rng;
use crate::hash::{xxh64, HashKind};

const EMPTY: u64 = u64::MAX;

/// Table slot = high 32 hash bits (tag) << 32 | id: a probe rejects
/// mismatches without touching `hashes` or the string arena.
#[inline]
fn slot(h: u64, id: u32) -> u64 {
    (h & 0xFFFF_FFFF_0000_0000) | id as u64
}

/// Interner: strings live back-to-back in one `String`; the table holds ids
/// (linear probing, power-of-two size, hash tag stored in the slot).
pub struct Interner {
    buf: String,
    spans: Vec<(u32, u32)>,
    hashes: Vec<u64>,
    table: Vec<u64>,
    mask: usize,
}

impl Interner {
    pub fn with_capacity(names: usize, bytes: usize) -> Self {
        let size = (names.max(8) * 2).next_power_of_two();
        Interner {
            buf: String::with_capacity(bytes),
            spans: Vec::with_capacity(names),
            hashes: Vec::with_capacity(names),
            table: vec![EMPTY; size],
            mask: size - 1,
        }
    }
    pub fn len(&self) -> usize {
        self.spans.len()
    }
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
    /// Empties the interner but keeps every allocation.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.spans.clear();
        self.hashes.clear();
        self.table.fill(EMPTY);
    }
    #[inline]
    pub fn resolve(&self, id: u32) -> &str {
        let (a, l) = self.spans[id as usize];
        &self.buf[a as usize..(a + l) as usize]
    }
    #[inline]
    fn find(&self, s: &str, h: u64) -> Result<u32, usize> {
        let mut i = h as usize & self.mask;
        loop {
            let e = self.table[i];
            if e == EMPTY {
                return Err(i);
            }
            let id = e as u32;
            if (e ^ h) >> 32 == 0 && self.resolve(id) == s {
                return Ok(id);
            }
            i = (i + 1) & self.mask;
        }
    }
    #[inline]
    pub fn get(&self, s: &str) -> Option<u32> {
        self.find(s, xxh64(s.as_bytes(), 0)).ok()
    }
    #[inline]
    pub fn intern(&mut self, s: &str) -> u32 {
        let h = xxh64(s.as_bytes(), 0);
        match self.find(s, h) {
            Ok(id) => id,
            Err(mut free) => {
                if (self.spans.len() + 1) * 2 > self.table.len() {
                    self.grow();
                    free = self.find(s, h).expect_err("not present");
                }
                let id = self.spans.len() as u32;
                self.spans.push((self.buf.len() as u32, s.len() as u32));
                self.buf.push_str(s);
                self.hashes.push(h);
                self.table[free] = slot(h, id);
                id
            }
        }
    }
    fn grow(&mut self) {
        let size = self.table.len() * 2;
        self.table = vec![EMPTY; size];
        self.mask = size - 1;
        for (id, &h) in self.hashes.iter().enumerate() {
            let mut i = h as usize & self.mask;
            while self.table[i] != EMPTY {
                i = (i + 1) & self.mask;
            }
            self.table[i] = slot(h, id as u32);
        }
    }
    pub fn arena_bytes(&self) -> usize {
        self.buf.len()
    }
}

/// Realistic asset paths, ~20% repeats of earlier names.
pub fn gen_names(n: usize, seed: u64) -> Vec<String> {
    const DIRS: &[&str] = &[
        "textures",
        "meshes",
        "audio/sfx",
        "audio/music",
        "materials",
        "shaders",
        "levels",
        "ui/icons",
        "anim",
        "fx",
    ];
    const WORDS: &[&str] = &[
        "rock", "tree", "door", "hero", "enemy", "crate", "wall", "floor", "torch", "water",
        "lava", "sky", "grass", "metal", "glass",
    ];
    const VARIANT: &[&str] = &[
        "albedo", "normal", "rough", "lod0", "lod1", "idle", "run", "hit", "loop", "a", "b",
    ];
    const EXT: &[&str] = &[
        "dds", "mesh", "ogg", "mat", "hlsl", "lvl", "png", "anim", "fx",
    ];
    let mut r = Rng::new(seed);
    let mut out: Vec<String> = Vec::with_capacity(n);
    for _ in 0..n {
        if !out.is_empty() && r.chance(0.2) {
            let j = r.below(out.len() as u32) as usize;
            out.push(out[j].clone());
            continue;
        }
        let pick = |r: &mut Rng, a: &[&'static str]| a[r.below(a.len() as u32) as usize];
        let s = format!(
            "{}/{}_{}_{:05}_{}.{}",
            pick(&mut r, DIRS),
            pick(&mut r, WORDS),
            pick(&mut r, WORDS),
            r.below(100_000),
            pick(&mut r, VARIANT),
            pick(&mut r, EXT)
        );
        out.push(s);
    }
    out
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CollisionReport {
    pub hash: HashKind,
    pub bits: u32,
    pub unique_names: usize,
    pub colliding_pairs: u64,
    pub expected_pairs: f64,
    pub examples: Vec<(String, String, String)>,
}

/// Finds all pairs of distinct names whose hash, truncated to `bits`, is equal.
pub fn collisions(
    unique: &[&str],
    kind: HashKind,
    bits: u32,
    max_examples: usize,
) -> CollisionReport {
    let bits = bits.clamp(1, kind.native_bits());
    let mask = if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let mut hs: Vec<(u64, u32)> = unique
        .iter()
        .enumerate()
        .map(|(i, s)| (kind.hash(s.as_bytes()) & mask, i as u32))
        .collect();
    hs.sort_unstable();
    let mut pairs = 0u64;
    let mut examples = Vec::new();
    let mut i = 0;
    while i < hs.len() {
        let mut j = i + 1;
        while j < hs.len() && hs[j].0 == hs[i].0 {
            j += 1;
        }
        let k = (j - i) as u64;
        pairs += k * (k - 1) / 2;
        if k > 1 && examples.len() < max_examples {
            examples.push((
                unique[hs[i].1 as usize].to_string(),
                unique[hs[i + 1].1 as usize].to_string(),
                format!("{:0w$x}", hs[i].0, w = bits.div_ceil(4) as usize),
            ));
        }
        i = j;
    }
    let m = unique.len() as f64;
    CollisionReport {
        hash: kind,
        bits,
        unique_names: unique.len(),
        colliding_pairs: pairs,
        expected_pairs: m * (m - 1.0) / 2.0 / 2f64.powi(bits as i32),
        examples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interner_dedupes_and_resolves() {
        let mut it = Interner::with_capacity(2, 8); // forces several grows
        let names = gen_names(5000, 1);
        let ids: Vec<u32> = names.iter().map(|s| it.intern(s)).collect();
        for (s, &id) in names.iter().zip(&ids) {
            assert_eq!(it.resolve(id), s);
            assert_eq!(it.get(s), Some(id));
            assert_eq!(it.intern(s), id, "stable id");
        }
        let uniq: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(it.len(), uniq.len());
        assert_eq!(it.get("not/interned.dds"), None);
        it.clear();
        assert!(it.is_empty());
        assert_eq!(it.get(&names[0]), None);
        assert_eq!(it.intern("x"), 0);
    }

    #[test]
    fn collision_counting_is_exact() {
        // 8-bit truncation of 1000 names must collide, and pair count must
        // match a brute-force O(n^2) count.
        let names = gen_names(1000, 2);
        let mut u: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        u.sort_unstable();
        u.dedup();
        let rep = collisions(&u, HashKind::Fnv32, 8, 3);
        let mut brute = 0u64;
        for i in 0..u.len() {
            for j in i + 1..u.len() {
                if HashKind::Fnv32.hash(u[i].as_bytes()) & 0xFF
                    == HashKind::Fnv32.hash(u[j].as_bytes()) & 0xFF
                {
                    brute += 1;
                }
            }
        }
        assert_eq!(rep.colliding_pairs, brute);
        assert!(rep.colliding_pairs > 0);
        assert_eq!(rep.examples.len(), 3);
        assert_eq!(collisions(&u, HashKind::Xxh64, 64, 3).colliding_pairs, 0);
    }
}
