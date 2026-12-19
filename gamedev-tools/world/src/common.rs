//! Shared building blocks: errors, seeded RNG, grids, noise, ASCII maps and PNG IO.

use std::path::Path;

/// Library-wide error type.
#[derive(Debug, thiserror::Error)]
pub enum WorldError {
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

pub type Result<T> = std::result::Result<T, WorldError>;

/// Read a whole file to a string with a path-aware error.
pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| WorldError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Write a string to a file, creating parent directories.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|source| WorldError::Io {
                path: dir.display().to_string(),
                source,
            })?;
        }
    }
    std::fs::write(path, text).map_err(|source| WorldError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Parse JSON text into `T`, mapping errors to [`WorldError::Parse`].
pub fn parse_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| WorldError::Parse(e.to_string()))
}

/// Fast non-cryptographic hasher (the rustc "Fx" mixing step plus a final avalanche) for
/// small integer keys, where
/// SipHash's DoS resistance is unnecessary. Only used for lookups, never for iteration
/// order, so outputs do not depend on it.
#[derive(Debug, Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes(c.try_into().expect("8-byte chunk")));
        }
        for &b in chunks.remainder() {
            self.add(b as u64);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        // The multiply-rotate rounds only push entropy upwards; a SplitMix64-style
        // finaliser spreads it into the low bits the hash table indexes with (keys like
        // "e0000001" differ only in their high bytes).
        let mut z = self.hash;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// `HashMap` using [`FxHasher`].
pub type FxHashMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<FxHasher>>;

/// Deterministic SplitMix64-seeded xoshiro256** generator.
#[derive(Debug, Clone)]
pub struct Rng {
    s: [u64; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        Rng {
            s: [next(), next(), next(), next()],
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform float in [0, 1).
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// Uniform float in [lo, hi).
    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.f64()
    }

    /// Uniform integer in [0, n). Returns 0 if n == 0.
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }

    /// Uniform integer in [lo, hi] inclusive.
    pub fn range_i(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// Dense row-major 2D grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid<T> {
    pub w: usize,
    pub h: usize,
    pub data: Vec<T>,
}

impl<T: Clone> Grid<T> {
    pub fn new(w: usize, h: usize, fill: T) -> Self {
        Grid {
            w,
            h,
            data: vec![fill; w * h],
        }
    }
}

impl<T> Grid<T> {
    #[inline]
    pub fn idx(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> &T {
        &self.data[y * self.w + x]
    }
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, v: T) {
        let i = y * self.w + x;
        self.data[i] = v;
    }
    #[inline]
    pub fn in_bounds(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h
    }
}

/// 4-neighbour offsets.
pub const N4: [(i64, i64); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
/// 8-neighbour offsets.
pub const N8: [(i64, i64); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (-1, 1),
    (1, -1),
    (-1, -1),
];

/// `x.floor()` without a libm call on targets lacking SSE4.1. Bit-identical to
/// `f64::floor` for every input: the integer fast path only runs where `x as i64` is
/// exact, and zero, NaN and huge magnitudes fall back to `floor` itself.
#[inline]
pub fn fast_floor(x: f64) -> f64 {
    if x.abs() < 4.0e15 && x != 0.0 {
        let t = x as i64 as f64;
        if t > x {
            t - 1.0
        } else {
            t
        }
    } else {
        x.floor()
    }
}

/// Seeded 2D value noise with smooth interpolation.
#[derive(Debug, Clone)]
pub struct ValueNoise {
    perm: [u8; 512],
    vals: [f64; 256],
}

impl ValueNoise {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let mut p: Vec<u8> = (0..=255u8).collect();
        rng.shuffle(&mut p);
        let mut perm = [0u8; 512];
        for i in 0..512 {
            perm[i] = p[i & 255];
        }
        let mut vals = [0.0; 256];
        for v in vals.iter_mut() {
            *v = rng.f64() * 2.0 - 1.0;
        }
        ValueNoise { perm, vals }
    }

    #[inline]
    fn lattice(&self, x: i64, y: i64) -> f64 {
        let xi = (x & 255) as usize;
        let yi = (y & 255) as usize;
        // perm[xi] <= 255 and yi <= 255, so the sum indexes inside the 512-entry table.
        self.vals[self.perm[(self.perm[xi] as usize + yi) & 511] as usize]
    }

    /// Value noise in roughly [-1, 1].
    #[inline]
    pub fn sample(&self, x: f64, y: f64) -> f64 {
        let x0 = fast_floor(x);
        let y0 = fast_floor(y);
        let fx = x - x0;
        let fy = y - y0;
        let sx = fx * fx * fx * (fx * (fx * 6.0 - 15.0) + 10.0);
        let sy = fy * fy * fy * (fy * (fy * 6.0 - 15.0) + 10.0);
        let (ix, iy) = (x0 as i64, y0 as i64);
        let a = self.lattice(ix, iy);
        let b = self.lattice(ix + 1, iy);
        let c = self.lattice(ix, iy + 1);
        let d = self.lattice(ix + 1, iy + 1);
        let top = a + (b - a) * sx;
        let bot = c + (d - c) * sx;
        top + (bot - top) * sy
    }

    /// Fractal Brownian motion, normalised to roughly [-1, 1].
    pub fn fbm(&self, x: f64, y: f64, octaves: u32, lacunarity: f64, gain: f64) -> f64 {
        let mut sum = 0.0;
        let mut amp = 1.0;
        let mut freq = 1.0;
        let mut norm = 0.0;
        for o in 0..octaves {
            let off = o as f64 * 17.31;
            sum += amp * self.sample(x * freq + off, y * freq - off);
            norm += amp;
            amp *= gain;
            freq *= lacunarity;
        }
        if norm > 0.0 {
            sum / norm
        } else {
            0.0
        }
    }

    /// Ridged multifractal noise in [0, 1].
    pub fn ridged(&self, x: f64, y: f64, octaves: u32, lacunarity: f64, gain: f64) -> f64 {
        let mut sum = 0.0;
        let mut amp = 0.5;
        let mut freq = 1.0;
        let mut norm = 0.0;
        let mut weight = 1.0;
        for o in 0..octaves {
            let off = o as f64 * 31.7;
            let mut n = 1.0 - self.sample(x * freq + off, y * freq + off).abs();
            n *= n;
            n *= weight;
            weight = (n * 2.0).clamp(0.0, 1.0);
            sum += n * amp;
            norm += amp;
            amp *= gain;
            freq *= lacunarity;
        }
        if norm > 0.0 {
            sum / norm
        } else {
            0.0
        }
    }
}

/// Normalise a float slice into [0, 1] in place.
pub fn normalize(v: &mut [f64]) {
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for &x in v.iter() {
        lo = lo.min(x);
        hi = hi.max(x);
    }
    let span = if hi - lo > 1e-12 { hi - lo } else { 1.0 };
    for x in v.iter_mut() {
        *x = (*x - lo) / span;
    }
}

/// Parse an ASCII map (lines of characters) into a char grid. Ragged lines are padded with `pad`.
pub fn parse_ascii(text: &str, pad: char) -> Result<Grid<char>> {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return Err(WorldError::Parse("empty ascii map".into()));
    }
    let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let mut g = Grid::new(w, lines.len(), pad);
    for (y, l) in lines.iter().enumerate() {
        for (x, c) in l.chars().enumerate() {
            g.set(x, y, c);
        }
    }
    Ok(g)
}

/// Render a char grid as ASCII text with trailing newline.
pub fn render_ascii(g: &Grid<char>) -> String {
    let mut s = String::with_capacity((g.w + 1) * g.h);
    for y in 0..g.h {
        for x in 0..g.w {
            s.push(*g.get(x, y));
        }
        s.push('\n');
    }
    s
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|source| WorldError::Io {
                path: dir.display().to_string(),
                source,
            })?;
        }
    }
    Ok(())
}

/// Save a [0,1] float grid as a 16-bit grayscale PNG.
pub fn save_gray16(path: &Path, g: &Grid<f64>) -> Result<()> {
    ensure_parent(path)?;
    let buf: Vec<u16> = g
        .data
        .iter()
        .map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
        .collect();
    let img =
        image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_raw(g.w as u32, g.h as u32, buf)
            .ok_or_else(|| WorldError::Image("buffer size mismatch".into()))?;
    img.save(path).map_err(|e| WorldError::Image(e.to_string()))
}

/// Save an RGB grid as an 8-bit PNG.
pub fn save_rgb(path: &Path, g: &Grid<[u8; 3]>) -> Result<()> {
    ensure_parent(path)?;
    let mut buf = Vec::with_capacity(g.data.len() * 3);
    for p in &g.data {
        buf.extend_from_slice(p);
    }
    let img = image::RgbImage::from_raw(g.w as u32, g.h as u32, buf)
        .ok_or_else(|| WorldError::Image("buffer size mismatch".into()))?;
    img.save(path).map_err(|e| WorldError::Image(e.to_string()))
}

/// Load any PNG as a [0,1] luminance float grid (16-bit precision preserved).
pub fn load_gray(path: &Path) -> Result<Grid<f64>> {
    let img =
        image::open(path).map_err(|e| WorldError::Image(format!("{}: {e}", path.display())))?;
    let l = img.to_luma16();
    let (w, h) = (l.width() as usize, l.height() as usize);
    let data = l.pixels().map(|p| p.0[0] as f64 / 65535.0).collect();
    Ok(Grid { w, h, data })
}

/// Simple terrain colour ramp for previews (`sea` is the water level in [0,1]).
pub fn terrain_color(h: f64, sea: f64) -> [u8; 3] {
    let lerp = |a: [f64; 3], b: [f64; 3], t: f64| -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        [
            (a[0] + (b[0] - a[0]) * t) as u8,
            (a[1] + (b[1] - a[1]) * t) as u8,
            (a[2] + (b[2] - a[2]) * t) as u8,
        ]
    };
    if h < sea {
        lerp([10.0, 30.0, 90.0], [40.0, 110.0, 180.0], h / sea.max(1e-6))
    } else {
        let t = (h - sea) / (1.0 - sea).max(1e-6);
        if t < 0.5 {
            lerp([70.0, 140.0, 60.0], [140.0, 120.0, 80.0], t * 2.0)
        } else {
            lerp([140.0, 120.0, 80.0], [245.0, 245.0, 245.0], (t - 0.5) * 2.0)
        }
    }
}

/// Generate a normalised fBm heightmap; shared by several tools.
pub fn fbm_heightmap(w: usize, h: usize, seed: u64, scale: f64, octaves: u32) -> Grid<f64> {
    let noise = ValueNoise::new(seed);
    let mut g = Grid::new(w, h, 0.0);
    for y in 0..h {
        for x in 0..w {
            let v = noise.fbm(x as f64 / scale, y as f64 / scale, octaves, 2.0, 0.5);
            g.set(x, y, v);
        }
    }
    normalize(&mut g.data);
    g
}

/// FNV-1a 64-bit hash, handy for determinism checks.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut c = Rng::new(43);
        assert_ne!(Rng::new(42).next_u64(), c.next_u64());
    }

    #[test]
    fn rng_ranges() {
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            let f = r.f64();
            assert!((0.0..1.0).contains(&f));
            let i = r.range_i(3, 5);
            assert!((3..=5).contains(&i));
        }
    }

    #[test]
    fn noise_bounded_and_smooth() {
        let n = ValueNoise::new(7);
        for i in 0..200 {
            let x = i as f64 * 0.137;
            let v = n.fbm(x, x * 0.5, 5, 2.0, 0.5);
            assert!(v.abs() <= 1.0 + 1e-9);
            let d = (n.sample(x, 1.0) - n.sample(x + 1e-4, 1.0)).abs();
            assert!(d < 0.01);
        }
    }

    #[test]
    fn ascii_roundtrip() {
        let g = parse_ascii("##.\n#\n", ' ').unwrap();
        assert_eq!((g.w, g.h), (3, 2));
        assert_eq!(render_ascii(&g), "##.\n#  \n");
    }
}
