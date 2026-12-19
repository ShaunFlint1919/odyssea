//! Shared helpers: error type, exit-code convention, deterministic RNG,
//! base64, PNG IO, image metrics, small vector math and hashing.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Library error type. Binaries wrap it in `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum A3dError {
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

pub type Result<T> = std::result::Result<T, A3dError>;

impl A3dError {
    pub fn parse(what: impl Into<String>, msg: impl Into<String>) -> Self {
        A3dError::Parse {
            what: what.into(),
            msg: msg.into(),
        }
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        A3dError::Invalid(msg.into())
    }
}

/// Map a tool outcome to the exit-code convention:
/// `Ok(true)` → 0, `Ok(false)` (check failed) → 1, `Err` → 2.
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

pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| A3dError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| A3dError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub fn write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p).map_err(|source| A3dError::Io {
                path: p.to_path_buf(),
                source,
            })?;
        }
    }
    std::fs::write(path, data).map_err(|source| A3dError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Print a serializable report as pretty JSON.
pub fn print_json<T: serde::Serialize>(v: &T) {
    match serde_json::to_string_pretty(v) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("error: cannot serialize report: {e}"),
    }
}

// ---------------------------------------------------------------- RNG

/// SplitMix64: tiny deterministic PRNG (no `rand` dependency).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform float in [0, 1).
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform integer in [0, n).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

// ---------------------------------------------------------------- hashing

/// FNV-1a 64-bit hash; used to fingerprint encoder output.
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ---------------------------------------------------------------- base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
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

pub fn base64_decode(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err(A3dError::parse("base64", format!("invalid byte {c:#x}"))),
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

// ---------------------------------------------------------------- images

/// An 8-bit RGBA image.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgba8 {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba8 {
    pub fn new(width: u32, height: u32) -> Self {
        Rgba8 {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }
    #[inline]
    pub fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }
    #[inline]
    pub fn set(&mut self, x: u32, y: u32, p: [u8; 4]) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.data[i..i + 4].copy_from_slice(&p);
    }
    /// Copy a 4x4 block (edge pixels clamped) into `out` as RGBA.
    #[inline]
    pub fn block4x4(&self, bx: u32, by: u32, out: &mut [[u8; 4]; 16]) {
        for y in 0..4 {
            let sy = (by * 4 + y).min(self.height - 1);
            for x in 0..4 {
                let sx = (bx * 4 + x).min(self.width - 1);
                out[(y * 4 + x) as usize] = self.px(sx, sy);
            }
        }
    }
    /// Box-filter downsample to the next mip level.
    pub fn half(&self) -> Rgba8 {
        let w = (self.width / 2).max(1);
        let h = (self.height / 2).max(1);
        let mut out = Rgba8::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0u32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(self.width - 1);
                    let sy = (y * 2 + dy).min(self.height - 1);
                    let p = self.px(sx, sy);
                    for c in 0..4 {
                        acc[c] += p[c] as u32;
                    }
                }
                out.set(
                    x,
                    y,
                    [
                        ((acc[0] + 2) / 4) as u8,
                        ((acc[1] + 2) / 4) as u8,
                        ((acc[2] + 2) / 4) as u8,
                        ((acc[3] + 2) / 4) as u8,
                    ],
                );
            }
        }
        out
    }
}

pub fn load_png(path: &Path) -> Result<Rgba8> {
    let img = image::open(path).map_err(|e| A3dError::Image {
        path: path.to_path_buf(),
        msg: e.to_string(),
    })?;
    let rgba = img.to_rgba8();
    Ok(Rgba8 {
        width: rgba.width(),
        height: rgba.height(),
        data: rgba.into_raw(),
    })
}

pub fn save_png(path: &Path, img: &Rgba8) -> Result<()> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p).map_err(|source| A3dError::Io {
                path: p.to_path_buf(),
                source,
            })?;
        }
    }
    image::save_buffer(
        path,
        &img.data,
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| A3dError::Image {
        path: path.to_path_buf(),
        msg: e.to_string(),
    })
}

/// Encode an RGBA image to PNG bytes in memory.
pub fn png_bytes(img: &Rgba8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    use image::ImageEncoder;
    enc.write_image(
        &img.data,
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| A3dError::invalid(format!("png encode: {e}")))?;
    Ok(out)
}

/// Read width/height from a PNG header without decoding.
pub fn png_dims(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[0..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Some((w, h))
}

/// Image quality metrics between two same-sized images.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Quality {
    /// PSNR over RGB in dB (f64::INFINITY → identical, serialised as 999).
    pub psnr_rgb: f64,
    /// PSNR over the alpha channel in dB.
    pub psnr_alpha: f64,
    pub rmse_rgb: f64,
}

fn psnr_from_mse(mse: f64) -> f64 {
    if mse <= 1e-12 {
        999.0
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

pub fn quality(a: &Rgba8, b: &Rgba8) -> Result<Quality> {
    if a.width != b.width || a.height != b.height {
        return Err(A3dError::invalid("quality: image sizes differ"));
    }
    let mut se_rgb = 0u64;
    let mut se_a = 0u64;
    for (pa, pb) in a.data.chunks_exact(4).zip(b.data.chunks_exact(4)) {
        for c in 0..3 {
            let d = pa[c] as i64 - pb[c] as i64;
            se_rgb += (d * d) as u64;
        }
        let d = pa[3] as i64 - pb[3] as i64;
        se_a += (d * d) as u64;
    }
    let n = (a.width as f64) * (a.height as f64);
    let mse_rgb = se_rgb as f64 / (n * 3.0);
    Ok(Quality {
        psnr_rgb: psnr_from_mse(mse_rgb),
        psnr_alpha: psnr_from_mse(se_a as f64 / n),
        rmse_rgb: mse_rgb.sqrt(),
    })
}

// ---------------------------------------------------------------- vector math

pub type V3 = [f32; 3];

#[inline]
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
pub fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
#[inline]
pub fn length(a: V3) -> f32 {
    dot(a, a).sqrt()
}
#[inline]
pub fn normalize(a: V3) -> V3 {
    let l = length(a);
    if l > 1e-20 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 0.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for n in 0..10 {
            let data: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(37)).collect();
            let s = base64_encode(&data);
            assert_eq!(base64_decode(&s).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
    }

    #[test]
    fn rng_deterministic() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let f = a.f32();
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn psnr_identical_is_capped() {
        let a = Rgba8::new(4, 4);
        let q = quality(&a, &a).unwrap();
        assert_eq!(q.psnr_rgb, 999.0);
    }
}
