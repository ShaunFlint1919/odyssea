//! Shared building blocks: errors, file IO, seeded RNG, hashing, gradient noise,
//! base64/zlib helpers, validation issues, 2D grids and the voxel chunk format.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

/// Library-wide error type.
#[derive(Debug, thiserror::Error)]
pub enum LvxError {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error: {0}")]
    Parse(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("image error: {0}")]
    Image(String),
}

pub type Result<T> = std::result::Result<T, LvxError>;

fn io_err(path: &Path, source: std::io::Error) -> LvxError {
    LvxError::Io {
        path: path.display().to_string(),
        source,
    }
}

/// Read a whole file as UTF-8 text.
pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|e| io_err(path, e))
}

/// Read a whole file as bytes.
pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| io_err(path, e))
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
        }
    }
    Ok(())
}

/// Write bytes, creating parent directories.
pub fn write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    ensure_parent(path)?;
    std::fs::write(path, data).map_err(|e| io_err(path, e))
}

/// Write text, creating parent directories.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    write_bytes(path, text.as_bytes())
}

/// Parse JSON text into `T`.
pub fn parse_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| LvxError::Parse(e.to_string()))
}

/// Pretty JSON with a trailing newline (stable key order comes from the types).
pub fn to_json<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".into());
    s.push('\n');
    s
}

// ---------------------------------------------------------------- RNG and hashing

/// SplitMix64 finalizer: a strong 64-bit mixing function.
#[inline]
pub fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Hash of a seed and three integer coordinates.
#[inline]
pub fn hash3(seed: u64, x: i64, y: i64, z: i64) -> u64 {
    let mut h = mix64(seed ^ 0x9E37_79B9_7F4A_7C15);
    h = mix64(h ^ (x as u64).wrapping_mul(0x8CB9_2BA7_2F3D_8DD7));
    h = mix64(h ^ (y as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93));
    mix64(h ^ (z as u64).wrapping_mul(0xA076_1D64_78BD_642F))
}

/// Small deterministic RNG (SplitMix64 stream).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x5851_F42D_4C95_7F2D)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix64(self.0)
    }
    /// Uniform in [0, 1).
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
    /// Uniform integer in [0, n). `n` must be > 0.
    #[inline]
    pub fn below(&mut self, n: u64) -> u64 {
        ((self.next_u64() as u128 * n as u128) >> 64) as u64
    }
    /// Uniform in [lo, hi).
    #[inline]
    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

/// FNV-1a 64-bit checksum, used to fingerprint outputs.
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

// ---------------------------------------------------------------- noise

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn grad3(seed: u64, ix: i64, iy: i64, iz: i64, dx: f64, dy: f64, dz: f64) -> f64 {
    // 12 edge gradients of the cube, picked by hash.
    match hash3(seed, ix, iy, iz) % 12 {
        0 => dx + dy,
        1 => -dx + dy,
        2 => dx - dy,
        3 => -dx - dy,
        4 => dx + dz,
        5 => -dx + dz,
        6 => dx - dz,
        7 => -dx - dz,
        8 => dy + dz,
        9 => -dy + dz,
        10 => dy - dz,
        _ => -dy - dz,
    }
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Seeded 3D gradient (Perlin-style) noise, roughly in [-1, 1].
pub fn noise3(seed: u64, x: f64, y: f64, z: f64) -> f64 {
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let (dx, dy, dz) = (x - fx, y - fy, z - fz);
    let (u, v, w) = (fade(dx), fade(dy), fade(dz));
    let g = |a: i64, b: i64, c: i64| {
        grad3(
            seed,
            ix + a,
            iy + b,
            iz + c,
            dx - a as f64,
            dy - b as f64,
            dz - c as f64,
        )
    };
    let x00 = lerp(g(0, 0, 0), g(1, 0, 0), u);
    let x10 = lerp(g(0, 1, 0), g(1, 1, 0), u);
    let x01 = lerp(g(0, 0, 1), g(1, 0, 1), u);
    let x11 = lerp(g(0, 1, 1), g(1, 1, 1), u);
    lerp(lerp(x00, x10, v), lerp(x01, x11, v), w)
}

/// Fractal Brownian motion over [`noise3`].
pub fn fbm3(seed: u64, x: f64, y: f64, z: f64, octaves: u32) -> f64 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        sum += amp
            * noise3(
                seed.wrapping_add(o as u64 * 1013),
                x * freq,
                y * freq,
                z * freq,
            );
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

// ---------------------------------------------------------------- base64 / zlib

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 encoding with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Standard base64 decoding; whitespace is ignored, padding optional.
pub fn base64_decode(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err(LvxError::Parse(format!("invalid base64 byte 0x{c:02x}"))),
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// Decompress zlib or gzip data.
pub fn inflate(data: &[u8], gzip: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let r = if gzip {
        flate2::read::GzDecoder::new(data).read_to_end(&mut out)
    } else {
        flate2::read::ZlibDecoder::new(data).read_to_end(&mut out)
    };
    r.map_err(|e| LvxError::Parse(format!("decompression failed: {e}")))?;
    Ok(out)
}

/// Compress to zlib or gzip (gzip header has a zero mtime, so output is deterministic).
pub fn deflate(data: &[u8], gzip: bool) -> Vec<u8> {
    let lvl = flate2::Compression::default();
    if gzip {
        let mut e = flate2::GzBuilder::new().mtime(0).write(Vec::new(), lvl);
        e.write_all(data).expect("in-memory write");
        e.finish().expect("in-memory write")
    } else {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), lvl);
        e.write_all(data).expect("in-memory write");
        e.finish().expect("in-memory write")
    }
}

// ---------------------------------------------------------------- validation issues

/// Severity of a validation finding. Errors make checkers exit 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// One validation finding.
#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    pub fn error(code: &'static str, message: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Error,
            code,
            message: message.into(),
        }
    }
    pub fn warning(code: &'static str, message: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Warning,
            code,
            message: message.into(),
        }
    }
}

/// Count of error-severity issues.
pub fn error_count(issues: &[Issue]) -> usize {
    issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count()
}

/// Human-readable issue listing.
pub fn format_issues(issues: &[Issue]) -> String {
    let mut s = String::new();
    for i in issues {
        let tag = match i.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        s.push_str(&format!("{tag}[{}]: {}\n", i.code, i.message));
    }
    s
}

// ---------------------------------------------------------------- 2D grid

/// Dense row-major 2D grid of u32 cell values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<u32>,
}

impl Grid {
    pub fn new(width: usize, height: usize) -> Self {
        Grid {
            width,
            height,
            cells: vec![0; width * height],
        }
    }
    #[inline]
    pub fn get(&self, x: i64, y: i64) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            None
        } else {
            Some(self.cells[y as usize * self.width + x as usize])
        }
    }

    /// Parse an ASCII grid: each non-empty line is a row; every character is a cell whose
    /// value is looked up in `legend` (char → value). Unknown characters are an error.
    pub fn from_ascii(text: &str, legend: &[(char, u32)]) -> Result<Grid> {
        let rows: Vec<&str> = text
            .lines()
            .map(|l| l.trim_end())
            .filter(|l| !l.is_empty())
            .collect();
        if rows.is_empty() {
            return Err(LvxError::Parse("empty ASCII grid".into()));
        }
        let width = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
        let mut g = Grid::new(width, rows.len());
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                let v = legend
                    .iter()
                    .find(|(k, _)| *k == c)
                    .map(|(_, v)| *v)
                    .ok_or_else(|| {
                        LvxError::Parse(format!("unknown grid character {c:?} at {x},{y}"))
                    })?;
                g.cells[y * width + x] = v;
            }
        }
        Ok(g)
    }
}

// ---------------------------------------------------------------- voxels

/// Block ids used by the voxel tools.
pub mod block {
    pub const AIR: u8 = 0;
    pub const STONE: u8 = 1;
    pub const DIRT: u8 = 2;
    pub const GRASS: u8 = 3;
    pub const SAND: u8 = 4;
    pub const WATER: u8 = 5;
    pub const LOG: u8 = 6;
    pub const LEAVES: u8 = 7;
    pub const COAL: u8 = 8;
    pub const IRON: u8 = 9;
    pub const GOLD: u8 = 10;
    pub const GLOW: u8 = 11;
    pub const BEDROCK: u8 = 12;
    pub const COUNT: usize = 13;

    pub const NAMES: [&str; COUNT] = [
        "air",
        "stone",
        "dirt",
        "grass",
        "sand",
        "water",
        "log",
        "leaves",
        "coal_ore",
        "iron_ore",
        "gold_ore",
        "glowstone",
        "bedrock",
    ];

    /// Blocks light and hides neighbouring faces.
    #[inline]
    pub const fn is_opaque(b: u8) -> bool {
        !matches!(b, AIR | WATER | LEAVES)
    }

    /// Block-light emission level (0..=15).
    #[inline]
    pub const fn emission(b: u8) -> u8 {
        if b == GLOW {
            15
        } else {
            0
        }
    }

    /// Base RGB colour for previews and OBJ vertex colours.
    pub const fn color(b: u8) -> [u8; 3] {
        match b {
            STONE => [125, 125, 130],
            DIRT => [134, 96, 67],
            GRASS => [95, 159, 53],
            SAND => [219, 207, 163],
            WATER => [52, 99, 196],
            LOG => [102, 81, 51],
            LEAVES => [60, 120, 40],
            COAL => [55, 55, 60],
            IRON => [190, 150, 120],
            GOLD => [240, 210, 60],
            GLOW => [255, 230, 140],
            BEDROCK => [40, 40, 40],
            _ => [0, 0, 0],
        }
    }
}

/// A dense voxel chunk; index = x + sx * (z + sz * y) (y is up, so horizontal layers are
/// contiguous).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub sx: usize,
    pub sy: usize,
    pub sz: usize,
    pub blocks: Vec<u8>,
}

const CHUNK_MAGIC: &[u8; 4] = b"LVXC";

impl Chunk {
    pub fn new(sx: usize, sy: usize, sz: usize) -> Self {
        Chunk {
            sx,
            sy,
            sz,
            blocks: vec![0; sx * sy * sz],
        }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.blocks.len()
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
    #[inline]
    pub fn idx(&self, x: usize, y: usize, z: usize) -> usize {
        x + self.sx * (z + self.sz * y)
    }
    #[inline]
    pub fn in_bounds(&self, x: i64, y: i64, z: i64) -> bool {
        x >= 0
            && y >= 0
            && z >= 0
            && (x as usize) < self.sx
            && (y as usize) < self.sy
            && (z as usize) < self.sz
    }
    /// Block at a possibly out-of-bounds position (outside is air).
    #[inline]
    pub fn get(&self, x: i64, y: i64, z: i64) -> u8 {
        if self.in_bounds(x, y, z) {
            self.blocks[self.idx(x as usize, y as usize, z as usize)]
        } else {
            block::AIR
        }
    }
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, z: usize, b: u8) {
        let i = self.idx(x, y, z);
        self.blocks[i] = b;
    }

    /// Per-block-type counts.
    pub fn histogram(&self) -> [usize; 256] {
        let mut h = [0usize; 256];
        for &b in &self.blocks {
            h[b as usize] += 1;
        }
        h
    }

    /// Serialize: `LVXC`, version 1, u16 LE sx/sy/sz, then zlib-compressed block bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.blocks.len() / 4);
        out.extend_from_slice(CHUNK_MAGIC);
        out.push(1);
        for d in [self.sx, self.sy, self.sz] {
            out.extend_from_slice(&(d as u16).to_le_bytes());
        }
        out.extend_from_slice(&deflate(&self.blocks, false));
        out
    }

    pub fn from_bytes(data: &[u8]) -> Result<Chunk> {
        if data.len() < 11 || &data[0..4] != CHUNK_MAGIC {
            return Err(LvxError::Parse("not an LVXC chunk file (bad magic)".into()));
        }
        if data[4] != 1 {
            return Err(LvxError::Parse(format!(
                "unsupported chunk version {}",
                data[4]
            )));
        }
        let d = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]) as usize;
        let (sx, sy, sz) = (d(5), d(7), d(9));
        if sx == 0 || sy == 0 || sz == 0 {
            return Err(LvxError::Parse("chunk has a zero dimension".into()));
        }
        let blocks = inflate(&data[11..], false)?;
        if blocks.len() != sx * sy * sz {
            return Err(LvxError::Parse(format!(
                "chunk payload is {} bytes, expected {}",
                blocks.len(),
                sx * sy * sz
            )));
        }
        if let Some(b) = blocks.iter().find(|&&b| b as usize >= block::COUNT) {
            return Err(LvxError::Invalid(format!("unknown block id {b}")));
        }
        Ok(Chunk { sx, sy, sz, blocks })
    }

    pub fn load(path: &Path) -> Result<Chunk> {
        Chunk::from_bytes(&read_bytes(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_bytes(path, &self.to_bytes())
    }
}

/// Run `f` repeatedly for at least `min_iters` iterations and ~`min_secs`, returning the
/// best (minimum) seconds per call.
pub fn bench_best<F: FnMut()>(min_iters: usize, min_secs: f64, mut f: F) -> f64 {
    let start = Instant::now();
    let mut best = f64::INFINITY;
    let mut n = 0;
    while n < min_iters.max(1) || start.elapsed().as_secs_f64() < min_secs {
        let t = Instant::now();
        f();
        best = best.min(t.elapsed().as_secs_f64());
        n += 1;
        if n > 1_000_000 {
            break;
        }
    }
    best
}

/// Save an RGB image as PNG.
pub fn save_png(path: &Path, width: u32, height: u32, rgb: Vec<u8>) -> Result<()> {
    ensure_parent(path)?;
    let img = image::RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| LvxError::Image("pixel buffer size mismatch".into()))?;
    img.save(path).map_err(|e| LvxError::Image(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for n in 0..20usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 5) as u8).collect();
            assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
    }

    #[test]
    fn chunk_roundtrip_and_rng() {
        let mut c = Chunk::new(4, 3, 5);
        let mut r = Rng::new(7);
        for b in c.blocks.iter_mut() {
            *b = r.below(block::COUNT as u64) as u8;
        }
        assert_eq!(Chunk::from_bytes(&c.to_bytes()).unwrap(), c);
        assert!(Chunk::from_bytes(b"nope").is_err());
        let n = noise3(1, 0.5, 1.25, 2.75);
        assert!((-1.5..=1.5).contains(&n));
        assert_eq!(noise3(1, 3.0, 4.0, 5.0), 0.0);
    }
}
