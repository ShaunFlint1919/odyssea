//! Shared helpers: error type, deterministic RNG, RGBA images, PNG and WAV
//! IO, JSON/text output and the exit-code convention used by every tool.

use serde::Serialize;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Library error type. Binaries wrap it in `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum RetroError {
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

pub type Result<T> = std::result::Result<T, RetroError>;

impl RetroError {
    pub fn parse(what: impl Into<String>, msg: impl Into<String>) -> Self {
        RetroError::Parse {
            what: what.into(),
            msg: msg.into(),
        }
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        RetroError::Invalid(msg.into())
    }
}

/// Map a tool outcome to the shared exit-code convention:
/// `Ok(true)` → 0, `Ok(false)` (a check/constraint failed) → 1, `Err` → 2.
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

/// Print `value` as pretty JSON when `json` is set, otherwise print `text()`.
pub fn emit<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) {
    if json {
        match serde_json::to_string_pretty(value) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("error: json encoding failed: {e}"),
        }
    } else {
        print!("{}", text());
    }
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> RetroError + '_ {
    move |source| RetroError::Io {
        path: path.to_path_buf(),
        source,
    }
}

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(io_err(path))
}

pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(io_err(path))
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    write_bytes(path, text.as_bytes())
}

pub fn write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    ensure_parent(path)?;
    std::fs::write(path, data).map_err(io_err(path))
}

pub fn ensure_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(io_err(dir))
}

fn ensure_parent(path: &Path) -> Result<()> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => ensure_dir(p),
        _ => Ok(()),
    }
}

/// Parse a TOML document into `T`, naming the source in errors.
pub fn parse_toml<T: serde::de::DeserializeOwned>(what: &str, text: &str) -> Result<T> {
    toml::from_str(text).map_err(|e| RetroError::parse(what, e.to_string()))
}

// ---------------------------------------------------------------------------
// Deterministic RNG (SplitMix64)
// ---------------------------------------------------------------------------

/// SplitMix64: tiny, fast, fully deterministic.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x5EED_0FC0_FFEE)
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

// ---------------------------------------------------------------------------
// RGBA images
// ---------------------------------------------------------------------------

pub type Rgba = [u8; 4];

/// Simple owned RGBA8 image, row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<Rgba>,
}

impl Img {
    pub fn new(w: usize, h: usize, fill: Rgba) -> Self {
        Img {
            w,
            h,
            px: vec![fill; w * h],
        }
    }
    pub fn get(&self, x: usize, y: usize) -> Rgba {
        self.px[y * self.w + x]
    }
    pub fn set(&mut self, x: usize, y: usize, c: Rgba) {
        if x < self.w && y < self.h {
            self.px[y * self.w + x] = c;
        }
    }
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, c: Rgba) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                self.px[yy * self.w + xx] = c;
            }
        }
    }
}

pub fn load_png(path: &Path) -> Result<Img> {
    let img = image::open(path)
        .map_err(|e| RetroError::Image {
            path: path.to_path_buf(),
            msg: e.to_string(),
        })?
        .to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let px = img.pixels().map(|p| p.0).collect();
    Ok(Img { w, h, px })
}

pub fn save_png(path: &Path, img: &Img) -> Result<()> {
    ensure_parent(path)?;
    let mut raw = Vec::with_capacity(img.px.len() * 4);
    for p in &img.px {
        raw.extend_from_slice(p);
    }
    image::save_buffer(
        path,
        &raw,
        img.w as u32,
        img.h as u32,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| RetroError::Image {
        path: path.to_path_buf(),
        msg: e.to_string(),
    })
}

pub fn hex_color(c: Rgba) -> String {
    if c[3] == 0 {
        "transparent".to_string()
    } else {
        format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
    }
}

/// Weighted RGB distance (cheap perceptual approximation, "redmean").
pub fn color_dist(a: Rgba, b: Rgba) -> f32 {
    if a[3] == 0 || b[3] == 0 {
        return if a[3] == b[3] { 0.0 } else { 1.0e9 };
    }
    let rm = (a[0] as f32 + b[0] as f32) * 0.5;
    let dr = a[0] as f32 - b[0] as f32;
    let dg = a[1] as f32 - b[1] as f32;
    let db = a[2] as f32 - b[2] as f32;
    (2.0 + rm / 256.0) * dr * dr + 4.0 * dg * dg + (2.0 + (255.0 - rm) / 256.0) * db * db
}

/// Normalise fully transparent pixels to a single key so they compare equal.
pub fn norm(c: Rgba) -> Rgba {
    if c[3] == 0 {
        [0, 0, 0, 0]
    } else {
        c
    }
}

// ---------------------------------------------------------------------------
// WAV output
// ---------------------------------------------------------------------------

/// Encode mono f32 samples (-1..1) as a 16-bit PCM WAV file in memory.
pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn write_wav(path: &Path, samples: &[f32], rate: u32) -> Result<()> {
    write_bytes(path, &wav_bytes(samples, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..10 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let f = a.next_f32();
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn wav_header_is_well_formed() {
        let w = wav_bytes(&[0.0, 1.0, -1.0], 8000);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), 32767);
    }
}
