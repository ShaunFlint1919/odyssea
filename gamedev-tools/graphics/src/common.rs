//! Shared helpers: error type, deterministic RNG, colour-space math, PNG and
//! OBJ IO, small vector math and the exit-code convention used by every tool.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Library error type. Binaries wrap it in `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum GfxError {
    #[error("io error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {what}: {msg}")]
    Parse { what: String, msg: String },
    #[error("image error on {path}: {msg}")]
    Image { path: PathBuf, msg: String },
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, GfxError>;

impl GfxError {
    pub fn parse(what: impl Into<String>, msg: impl Into<String>) -> Self {
        GfxError::Parse {
            what: what.into(),
            msg: msg.into(),
        }
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        GfxError::Invalid(msg.into())
    }
}

/// Map a tool outcome to the shared exit-code convention:
/// `Ok(true)` → 0, `Ok(false)` (the tool found problems) → 1, `Err` → 2.
pub fn finish<E: Display>(r: std::result::Result<bool, E>) -> ExitCode {
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| GfxError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    ensure_parent(path)?;
    std::fs::write(path, text).map_err(|source| GfxError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub fn ensure_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|source| GfxError::Io {
        path: dir.to_path_buf(),
        source,
    })
}

fn ensure_parent(path: &Path) -> Result<()> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => ensure_dir(p),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Deterministic RNG (SplitMix64)
// ---------------------------------------------------------------------------

/// SplitMix64: tiny, fast, statistically decent, fully deterministic.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform integer in `[0, n)`.
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }
}

// ---------------------------------------------------------------------------
// Colour
// ---------------------------------------------------------------------------

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn to_u8(c: f32) -> u8 {
    (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Rec.709 luma.
pub fn luma(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/// A float RGBA image, row-major, values nominally in `[0, 1]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageF {
    pub width: u32,
    pub height: u32,
    pub px: Vec<[f32; 4]>,
}

impl ImageF {
    pub fn new(width: u32, height: u32) -> Self {
        ImageF {
            width,
            height,
            px: vec![[0.0; 4]; width as usize * height as usize],
        }
    }
    pub fn idx(&self, x: u32, y: u32) -> usize {
        y as usize * self.width as usize + x as usize
    }
    pub fn get(&self, x: u32, y: u32) -> [f32; 4] {
        self.px[self.idx(x, y)]
    }
    pub fn set(&mut self, x: u32, y: u32, v: [f32; 4]) {
        let i = self.idx(x, y);
        self.px[i] = v;
    }
    /// Convert the RGB channels from sRGB encoding to linear, in place.
    pub fn to_linear(&mut self) {
        // Exact 8-bit levels (as decoded from PNG) use a table of the very
        // same function values; anything else is computed directly.
        let lut = srgb_to_linear_levels();
        for p in &mut self.px {
            for c in p.iter_mut().take(3) {
                *c = match u8_level(*c) {
                    Some(k) => lut[k as usize],
                    None => srgb_to_linear(*c),
                };
            }
        }
    }
    /// Convert the RGB channels from linear to sRGB encoding, in place.
    pub fn to_srgb(&mut self) {
        if self.px.len() < 4096 {
            for p in &mut self.px {
                for c in p.iter_mut().take(3) {
                    *c = linear_to_srgb(*c);
                }
            }
            return;
        }
        // Images often hold few distinct values (e.g. a decoded PNG pushed
        // through a round trip), so memoise by input bits in a direct-mapped
        // cache. A hit returns the value `linear_to_srgb` produced for the
        // identical input, so results are unchanged.
        const BITS: u32 = 16;
        let mut cache = vec![(0u32, linear_to_srgb(0.0)); 1 << BITS];
        for p in &mut self.px {
            for c in p.iter_mut().take(3) {
                let b = c.to_bits();
                let slot = &mut cache[(b.wrapping_mul(0x9E37_79B1) >> (32 - BITS)) as usize];
                if slot.0 == b {
                    *c = slot.1;
                } else {
                    let v = linear_to_srgb(*c);
                    *slot = (b, v);
                    *c = v;
                }
            }
        }
    }
}

/// `U8_LEVELS[k] == k as f32 / 255.0`, the values `load_png` produces.
pub static U8_LEVELS: [f32; 256] = {
    let mut t = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = i as f32 / 255.0;
        i += 1;
    }
    t
};

/// `Some(k)` when `v` is bit-for-bit the 8-bit level `k as f32 / 255.0`.
pub fn u8_level(v: f32) -> Option<u8> {
    // An exact level lies within 1e-4 of k / 255, so the rounded guess is k.
    let k = (v * 255.0 + 0.5) as i32;
    if (0..=255).contains(&k) && U8_LEVELS[k as usize].to_bits() == v.to_bits() {
        Some(k as u8)
    } else {
        None
    }
}

/// `srgb_to_linear` of every 8-bit level.
fn srgb_to_linear_levels() -> &'static [f32; 256] {
    static T: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| srgb_to_linear(U8_LEVELS[i])))
}

pub fn load_png(path: &Path) -> Result<ImageF> {
    let img = image::open(path).map_err(|e| GfxError::Image {
        path: path.to_path_buf(),
        msg: e.to_string(),
    })?;
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let px = rgba
        .as_raw()
        .chunks_exact(4)
        .map(|p| {
            [
                U8_LEVELS[p[0] as usize],
                U8_LEVELS[p[1] as usize],
                U8_LEVELS[p[2] as usize],
                U8_LEVELS[p[3] as usize],
            ]
        })
        .collect();
    Ok(ImageF {
        width: w,
        height: h,
        px,
    })
}

pub fn save_png(path: &Path, img: &ImageF) -> Result<()> {
    ensure_parent(path)?;
    let mut buf = vec![0u8; img.px.len() * 4];
    for (o, p) in buf.chunks_exact_mut(4).zip(&img.px) {
        for k in 0..4 {
            o[k] = to_u8(p[k]);
        }
    }
    let out = image::RgbaImage::from_raw(img.width, img.height, buf)
        .ok_or_else(|| GfxError::invalid("image buffer size mismatch"))?;
    out.save(path).map_err(|e| GfxError::Image {
        path: path.to_path_buf(),
        msg: e.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Vector math
// ---------------------------------------------------------------------------

pub type V3 = [f64; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}
pub fn normalize(a: V3) -> V3 {
    let l = length(a);
    if l > 1e-30 {
        scale(a, 1.0 / l)
    } else {
        [0.0; 3]
    }
}

// ---------------------------------------------------------------------------
// OBJ meshes (triangulated)
// ---------------------------------------------------------------------------

/// One triangle corner: position index and optional texcoord index (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Corner {
    pub v: u32,
    pub vt: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub positions: Vec<V3>,
    pub uvs: Vec<[f64; 2]>,
    pub tris: Vec<[Corner; 3]>,
}

fn parse_index(tok: &str, count: usize, line: usize, what: &str) -> Result<u32> {
    let i: i64 = tok
        .parse()
        .map_err(|_| GfxError::parse(what, format!("line {line}: bad index '{tok}'")))?;
    let resolved = if i < 0 { count as i64 + i } else { i - 1 };
    if resolved < 0 || resolved >= count as i64 {
        return Err(GfxError::parse(
            what,
            format!("line {line}: index {i} out of range (have {count})"),
        ));
    }
    Ok(resolved as u32)
}

/// Parse a Wavefront OBJ (v / vt / f; polygons are fan-triangulated).
pub fn parse_obj(text: &str, what: &str) -> Result<Mesh> {
    let mut m = Mesh::default();
    let mut poly: Vec<Corner> = Vec::with_capacity(8);
    let mut toks: Vec<&str> = Vec::with_capacity(8);
    for (ln, raw) in text.lines().enumerate() {
        // Text before any comment; `split_whitespace` ignores the padding.
        let line = match raw.find('#') {
            Some(i) => &raw[..i],
            None => raw,
        };
        toks.clear();
        // ASCII fast path; U+000B is Unicode whitespace but not ASCII
        // whitespace, so such lines take the general splitter.
        if line.is_ascii() && !line.contains('\x0B') {
            toks.extend(line.split_ascii_whitespace());
        } else {
            toks.extend(line.split_whitespace());
        }
        let mut it = toks.iter().copied();
        let Some(tag) = it.next() else { continue };
        // First `N` numbers of the line (no allocation per line).
        fn nums<'t, const N: usize>(
            it: impl Iterator<Item = &'t str>,
            what: &str,
            ln: usize,
        ) -> Result<[f64; N]> {
            let mut v = [0.0; N];
            let mut got = 0;
            for (o, t) in v.iter_mut().zip(it) {
                *o = t
                    .parse::<f64>()
                    .map_err(|_| GfxError::parse(what, format!("line {}: bad number", ln + 1)))?;
                got += 1;
            }
            if got < N {
                return Err(GfxError::parse(
                    what,
                    format!("line {}: expected {N} numbers", ln + 1),
                ));
            }
            Ok(v)
        }
        match tag {
            "v" => {
                m.positions.push(nums::<3>(it, what, ln)?);
            }
            "vt" => {
                m.uvs.push(nums::<2>(it, what, ln)?);
            }
            "f" => {
                poly.clear();
                for tok in it {
                    let mut parts = tok.split('/');
                    let v =
                        parse_index(parts.next().unwrap_or(""), m.positions.len(), ln + 1, what)?;
                    let vt = match parts.next() {
                        Some(s) if !s.is_empty() => {
                            Some(parse_index(s, m.uvs.len(), ln + 1, what)?)
                        }
                        _ => None,
                    };
                    poly.push(Corner { v, vt });
                }
                if poly.len() < 3 {
                    return Err(GfxError::parse(
                        what,
                        format!("line {}: face with fewer than 3 vertices", ln + 1),
                    ));
                }
                for k in 1..poly.len() - 1 {
                    m.tris.push([poly[0], poly[k], poly[k + 1]]);
                }
            }
            _ => {}
        }
    }
    Ok(m)
}

pub fn load_obj(path: &Path) -> Result<Mesh> {
    parse_obj(&read_text(path)?, &path.display().to_string())
}

/// Serialise a mesh to OBJ text.
pub fn write_obj(m: &Mesh) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(m.positions.len() * 32 + m.tris.len() * 24);
    // `push_fixed` writes exactly what `{:.6}` would.
    for p in &m.positions {
        s.push('v');
        for &c in p {
            s.push(' ');
            push_fixed(&mut s, c, 6);
        }
        s.push('\n');
    }
    for t in &m.uvs {
        s.push_str("vt");
        for &c in t {
            s.push(' ');
            push_fixed(&mut s, c, 6);
        }
        s.push('\n');
    }
    for t in &m.tris {
        s.push('f');
        for c in t {
            match c.vt {
                Some(vt) => {
                    let _ = write!(s, " {}/{}", c.v + 1, vt + 1);
                }
                None => {
                    let _ = write!(s, " {}", c.v + 1);
                }
            }
        }
        s.push('\n');
    }
    s
}

/// Round up `v` to a multiple of `a` (a > 0).
pub fn round_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

/// Append `v` formatted exactly as `format!("{v:.decimals$}")` would, but
/// without the general float formatter (whose exact mode often falls back
/// to slow bignum arithmetic). The exact binary value is scaled by
/// 10^decimals in integer arithmetic and rounded half to even, like `fmt`;
/// non-finite or very large values use `fmt` itself.
pub fn push_fixed(out: &mut String, v: f64, decimals: u32) {
    use std::fmt::Write as _;
    if !v.is_finite() || v.abs() >= 1e15 || decimals > 9 {
        let _ = write!(out, "{:.*}", decimals as usize, v);
        return;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (m, e) = if exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp - 1075)
    };
    let scale = 10u128.pow(decimals);
    // |v| < 1e15 and scale <= 1e9 keep every product below 2^84.
    let n: u128 = if e >= 0 {
        (m as u128 * scale) << e
    } else {
        let sh = (-e) as u32;
        if sh >= 120 {
            0 // below 2^-36 after scaling: rounds to zero
        } else {
            let p = m as u128 * scale;
            let q = p >> sh;
            let r = p & ((1u128 << sh) - 1);
            let half = 1u128 << (sh - 1);
            if r > half || (r == half && q & 1 == 1) {
                q + 1
            } else {
                q
            }
        }
    };
    if bits >> 63 == 1 {
        out.push('-');
    }
    let _ = write!(out, "{}", n / scale);
    if decimals > 0 {
        let _ = write!(out, ".{:0width$}", n % scale, width = decimals as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_fixed_matches_fmt() {
        let mut rng = Rng::new(99);
        let mut vals: Vec<f64> = vec![
            0.0,
            -0.0,
            0.25,
            0.125,
            0.375,
            0.03125,
            -0.03125,
            5e-5,
            1.5e-4,
            2.5,
            1e-300,
            -1e-300,
            5e-324,
            999999.99995,
            0.5,
            1.5,
            -2.5,
            1e14,
            9.99999e14,
            123456.0000005,
        ];
        for _ in 0..20000 {
            let r = rng.next_u64();
            vals.push(f64::from_bits(r));
            vals.push((r % 2_000_000) as f64 / 64.0 - 15625.0);
            vals.push(((r >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 2e3);
            vals.push((r % 100_000) as f64 * 1e-5);
            vals.push(((r % 1_000_000) as f32 * 1e-6) as f64);
        }
        let mut s = String::new();
        for &v in &vals {
            for d in [0u32, 1, 4, 6, 9] {
                s.clear();
                push_fixed(&mut s, v, d);
                assert_eq!(s, format!("{:.*}", d as usize, v), "{v:e} .{d}");
            }
            // f32 values print like their exact f64 widening.
            let f = v as f32;
            s.clear();
            push_fixed(&mut s, f as f64, 6);
            assert_eq!(s, format!("{f:.6}"), "{f:e}");
        }
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let f = Rng::new(7).next_f32();
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn srgb_roundtrip() {
        for i in 0..=255 {
            let c = i as f32 / 255.0;
            assert!((linear_to_srgb(srgb_to_linear(c)) - c).abs() < 1e-4);
        }
    }

    #[test]
    fn colour_conversion_fast_paths_are_exact() {
        // Large enough for the memoised path, with repeated and fresh values.
        let mut img = ImageF::new(128, 64);
        let mut rng = Rng::new(3);
        for (i, p) in img.px.iter_mut().enumerate() {
            *p = if i % 3 == 0 {
                [
                    rng.next_f32(),
                    rng.next_f32() * 1.5 - 0.2,
                    rng.next_f32(),
                    1.0,
                ]
            } else {
                let k = rng.below(256) as f32;
                [k / 255.0, (255.0 - k) / 255.0, 0.5, 1.0]
            };
        }
        let mut lin = img.clone();
        lin.to_linear();
        let mut srgb = img.clone();
        srgb.to_srgb();
        for (i, p) in img.px.iter().enumerate() {
            for (c, &v) in p.iter().enumerate().take(3) {
                assert_eq!(lin.px[i][c].to_bits(), srgb_to_linear(v).to_bits());
                assert_eq!(srgb.px[i][c].to_bits(), linear_to_srgb(v).to_bits());
            }
        }
        for k in 0..=255u8 {
            assert_eq!(u8_level(k as f32 / 255.0), Some(k));
        }
        assert_eq!(u8_level(0.5), None);
        assert_eq!(u8_level(-0.0), None);
    }

    #[test]
    fn obj_parse_odd_whitespace_and_errors() {
        let m = parse_obj("v 0 0 0 # c\nv\t1 0 0\nv 1\x0b1 0\r\nf 1 2 3\n", "t").unwrap();
        assert_eq!(m.positions[2], [1.0, 1.0, 0.0]);
        assert_eq!(m.tris.len(), 1);
        for bad in ["v 0 0\n", "v 0 x 0\n", "v 0 0 0\nf 1 2\n", "vt 1\n"] {
            assert!(parse_obj(bad, "t").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn obj_parse_and_triangulate() {
        let m = parse_obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nf 1/1 2/1 3/1 4/1\n",
            "t",
        )
        .unwrap();
        assert_eq!(m.tris.len(), 2);
        assert_eq!(m.tris[1][2].v, 3);
        assert!(parse_obj("v 0 0 0\nf 1 2 3\n", "t").is_err());
        let again = parse_obj(&write_obj(&m), "t").unwrap();
        assert_eq!(again.tris, m.tris);
    }
}
