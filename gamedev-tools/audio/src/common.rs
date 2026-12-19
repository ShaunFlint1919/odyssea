//! Shared building blocks: error type, a minimal RIFF/WAV reader & writer,
//! a seeded PRNG, a radix-2 FFT and small dB helpers.

use std::f32::consts::PI;
use std::path::Path;

/// Library-wide error type.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid WAV data: {0}")]
    Wav(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, AudioError>;

/// Read a whole file, mapping the error to [`AudioError::Io`].
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Write a whole file (creating parent directories), mapping errors to [`AudioError::Io`].
pub fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let io = |source| AudioError::Io {
        path: path.display().to_string(),
        source,
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
    }
    std::fs::write(path, data).map_err(io)
}

/// Read and parse a TOML file into `T`.
pub fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = read_file(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| AudioError::Parse(format!("{} is not UTF-8", path.display())))?;
    toml::from_str(&text).map_err(|e| AudioError::Parse(format!("{}: {e}", path.display())))
}

// ---------------------------------------------------------------------------
// WAV
// ---------------------------------------------------------------------------

/// Sample encoding used when writing a WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SampleFormat {
    Pcm16,
    Float32,
}

/// A loop region in sample frames (`end` is inclusive, as in the `smpl` chunk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct LoopRegion {
    pub start: u32,
    pub end: u32,
}

/// Decoded audio: interleaved `f32` samples in [-1, 1].
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
    /// Loops from an `smpl` chunk, if any.
    pub loops: Vec<LoopRegion>,
    /// Format the file was stored in (pcm16 for any integer PCM).
    pub source_format: SampleFormat,
    pub source_bits: u16,
}

impl Wav {
    pub fn new(sample_rate: u32, channels: u16, samples: Vec<f32>) -> Self {
        Wav {
            sample_rate,
            channels,
            samples,
            loops: Vec::new(),
            source_format: SampleFormat::Pcm16,
            source_bits: 16,
        }
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }

    pub fn duration_s(&self) -> f64 {
        self.frames() as f64 / self.sample_rate.max(1) as f64
    }

    /// Down-mix to mono (average of channels).
    pub fn mono(&self) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        if ch == 1 {
            return self.samples.clone();
        }
        self.samples
            .chunks_exact(ch)
            .map(|f| f.iter().sum::<f32>() / ch as f32)
            .collect()
    }

    /// Absolute sample peak (linear).
    pub fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    pub fn load(path: &Path) -> Result<Wav> {
        let bytes = read_file(path)?;
        Wav::from_bytes(&bytes).map_err(|e| match e {
            AudioError::Wav(m) => AudioError::Wav(format!("{}: {m}", path.display())),
            other => other,
        })
    }

    pub fn save(&self, path: &Path, fmt: SampleFormat) -> Result<()> {
        write_file(path, &self.to_bytes(fmt))
    }

    /// Parse a RIFF/WAVE byte buffer (PCM 8/16/24/32-bit, IEEE float 32, extensible).
    pub fn from_bytes(bytes: &[u8]) -> Result<Wav> {
        let chunks = riff_chunks(bytes)?;
        let fmt = chunks
            .iter()
            .find(|c| &c.id == b"fmt ")
            .ok_or_else(|| AudioError::Wav("missing fmt chunk".into()))?;
        let f = parse_fmt(fmt.data)?;
        let data = chunks
            .iter()
            .find(|c| &c.id == b"data")
            .ok_or_else(|| AudioError::Wav("missing data chunk".into()))?
            .data;
        if f.channels == 0 || f.sample_rate == 0 {
            return Err(AudioError::Wav("zero channels or sample rate".into()));
        }
        let samples: Vec<f32> = match (f.format, f.bits) {
            (1, 8) => data.iter().map(|&b| (b as f32 - 128.0) / 128.0).collect(),
            (1, 16) => data
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                .collect(),
            (1, 24) => data
                .chunks_exact(3)
                .map(|b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0)
                .collect(),
            (1, 32) => data
                .chunks_exact(4)
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
                .collect(),
            (3, 32) => data
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect(),
            (fmt, bits) => {
                return Err(AudioError::Wav(format!(
                    "unsupported encoding (format tag {fmt}, {bits} bits)"
                )))
            }
        };
        let mut wav = Wav::new(f.sample_rate, f.channels, samples);
        wav.source_format = if f.format == 3 {
            SampleFormat::Float32
        } else {
            SampleFormat::Pcm16
        };
        wav.source_bits = f.bits;
        let extra = wav.samples.len() % f.channels as usize;
        wav.samples.truncate(wav.samples.len() - extra);
        if let Some(smpl) = chunks.iter().find(|c| &c.id == b"smpl") {
            wav.loops = parse_smpl(smpl.data);
        }
        Ok(wav)
    }

    /// Serialize as a RIFF/WAVE file, including an `smpl` chunk when loops exist.
    pub fn to_bytes(&self, fmt: SampleFormat) -> Vec<u8> {
        let (tag, bits) = match fmt {
            SampleFormat::Pcm16 => (1u16, 16u16),
            SampleFormat::Float32 => (3u16, 32u16),
        };
        let block_align = self.channels * bits / 8;
        let mut fmt_chunk = Vec::with_capacity(16);
        fmt_chunk.extend_from_slice(&tag.to_le_bytes());
        fmt_chunk.extend_from_slice(&self.channels.to_le_bytes());
        fmt_chunk.extend_from_slice(&self.sample_rate.to_le_bytes());
        fmt_chunk.extend_from_slice(&(self.sample_rate * block_align as u32).to_le_bytes());
        fmt_chunk.extend_from_slice(&block_align.to_le_bytes());
        fmt_chunk.extend_from_slice(&bits.to_le_bytes());

        let mut data = Vec::with_capacity(self.samples.len() * bits as usize / 8);
        for &s in &self.samples {
            match fmt {
                SampleFormat::Pcm16 => data.extend_from_slice(&f32_to_i16(s).to_le_bytes()),
                SampleFormat::Float32 => data.extend_from_slice(&s.to_le_bytes()),
            }
        }
        let mut chunks: Vec<([u8; 4], Vec<u8>)> = vec![(*b"fmt ", fmt_chunk), (*b"data", data)];
        if !self.loops.is_empty() {
            chunks.push((*b"smpl", build_smpl(self.sample_rate, &self.loops)));
        }
        build_riff(b"WAVE", &chunks)
    }
}

/// Convert a float sample to 16-bit PCM with clamping and rounding.
pub fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// A borrowed RIFF sub-chunk.
#[derive(Debug, Clone, Copy)]
pub struct Chunk<'a> {
    pub id: [u8; 4],
    pub data: &'a [u8],
}

/// Split a RIFF/WAVE buffer into its top-level chunks.
pub fn riff_chunks(bytes: &[u8]) -> Result<Vec<Chunk<'_>>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::Wav("not a RIFF/WAVE file".into()));
    }
    let mut out = Vec::new();
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
        let len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let start = pos + 8;
        // Tolerate a truncated final data chunk (common with streamed writers).
        let end = (start + len).min(bytes.len());
        out.push(Chunk {
            id,
            data: &bytes[start..end],
        });
        pos = start + len + (len & 1);
    }
    Ok(out)
}

/// Assemble a RIFF file from `(id, payload)` chunks, padding odd chunks.
pub fn build_riff(form: &[u8; 4], chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let body: usize = chunks
        .iter()
        .map(|(_, d)| 8 + d.len() + (d.len() & 1))
        .sum();
    let mut out = Vec::with_capacity(12 + body);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + body) as u32).to_le_bytes());
    out.extend_from_slice(form);
    for (id, d) in chunks {
        out.extend_from_slice(id);
        out.extend_from_slice(&(d.len() as u32).to_le_bytes());
        out.extend_from_slice(d);
        if d.len() & 1 == 1 {
            out.push(0);
        }
    }
    out
}

/// Parsed `fmt ` chunk fields.
#[derive(Debug, Clone, Copy)]
pub struct FmtInfo {
    pub format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub block_align: u16,
    pub bits: u16,
    /// First word of the extension (e.g. samples-per-block for IMA ADPCM).
    pub ext_word: u16,
}

pub fn parse_fmt(d: &[u8]) -> Result<FmtInfo> {
    if d.len() < 16 {
        return Err(AudioError::Wav("fmt chunk too short".into()));
    }
    let u16_at = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
    let mut format = u16_at(0);
    let cb = if d.len() >= 18 { u16_at(16) } else { 0 };
    let ext_word = if cb >= 2 && d.len() >= 20 {
        u16_at(18)
    } else {
        0
    };
    if format == 0xFFFE && d.len() >= 26 {
        format = u16_at(24); // first two bytes of the SubFormat GUID
    }
    Ok(FmtInfo {
        format,
        channels: u16_at(2),
        sample_rate: u32::from_le_bytes([d[4], d[5], d[6], d[7]]),
        block_align: u16_at(12),
        bits: u16_at(14),
        ext_word,
    })
}

fn parse_smpl(d: &[u8]) -> Vec<LoopRegion> {
    let word = |i: usize| -> Option<u32> {
        d.get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let n = word(28).unwrap_or(0) as usize;
    (0..n.min(64))
        .filter_map(|i| {
            let base = 36 + i * 24;
            Some(LoopRegion {
                start: word(base + 8)?,
                end: word(base + 12)?,
            })
        })
        .collect()
}

fn build_smpl(sample_rate: u32, loops: &[LoopRegion]) -> Vec<u8> {
    let mut d = Vec::with_capacity(36 + loops.len() * 24);
    let period_ns = 1_000_000_000u64 / sample_rate.max(1) as u64;
    for w in [
        0u32,
        0,
        period_ns as u32,
        60,
        0,
        0,
        0,
        loops.len() as u32,
        0,
    ] {
        d.extend_from_slice(&w.to_le_bytes());
    }
    for (i, l) in loops.iter().enumerate() {
        for w in [i as u32, 0, l.start, l.end, 0, 0] {
            d.extend_from_slice(&w.to_le_bytes());
        }
    }
    d
}

// ---------------------------------------------------------------------------
// PRNG
// ---------------------------------------------------------------------------

/// SplitMix64: tiny, fast, fully deterministic seeded generator.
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
    /// Uniform in [0, 1).
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform in [lo, hi).
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
    /// Uniform in [-1, 1).
    pub fn bipolar(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

// ---------------------------------------------------------------------------
// FFT
// ---------------------------------------------------------------------------

/// Pre-planned in-place iterative radix-2 complex FFT (no allocation per call).
///
/// Twiddles are stored per stage contiguously (`stage_cos[half - 1 + k]` is the k-th
/// twiddle of the stage with butterfly span `half`), so the butterfly loop walks plain
/// slices and auto-vectorises. The values and the arithmetic are exactly those of the
/// textbook strided-twiddle loop, so results are bit-identical to it.
#[derive(Debug, Clone)]
pub struct Fft {
    n: usize,
    stage_cos: Vec<f32>,
    stage_sin: Vec<f32>,
    rev: Vec<usize>,
}

impl Fft {
    pub fn new(n: usize) -> Result<Fft> {
        if n < 2 || !n.is_power_of_two() {
            return Err(AudioError::Invalid(format!(
                "FFT size {n} must be a power of two >= 2"
            )));
        }
        let bits = n.trailing_zeros();
        let rev = (0..n)
            .map(|i| i.reverse_bits() >> (usize::BITS - bits))
            .collect();
        let cos: Vec<f32> = (0..n / 2)
            .map(|k| (2.0 * PI * k as f32 / n as f32).cos())
            .collect();
        let sin: Vec<f32> = (0..n / 2)
            .map(|k| -(2.0 * PI * k as f32 / n as f32).sin())
            .collect();
        let mut stage_cos = Vec::with_capacity(n);
        let mut stage_sin = Vec::with_capacity(n);
        let mut size = 2;
        while size <= n {
            let (half, step) = (size / 2, n / size);
            stage_cos.extend((0..half).map(|k| cos[k * step]));
            stage_sin.extend((0..half).map(|k| sin[k * step]));
            size *= 2;
        }
        Ok(Fft {
            n,
            stage_cos,
            stage_sin,
            rev,
        })
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Forward transform of `(re, im)` in place.
    pub fn forward(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        assert!(re.len() == n && im.len() == n, "FFT buffer size mismatch");
        for i in 0..n {
            let j = self.rev[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut size = 2;
        while size <= n {
            let half = size / 2;
            let wr_all = &self.stage_cos[half - 1..size - 1];
            let wi_all = &self.stage_sin[half - 1..size - 1];
            for (rc, ic) in re.chunks_exact_mut(size).zip(im.chunks_exact_mut(size)) {
                let (ra, rb) = rc.split_at_mut(half);
                let (ia, ib) = ic.split_at_mut(half);
                for k in 0..half {
                    let (wr, wi) = (wr_all[k], wi_all[k]);
                    let tr = rb[k] * wr - ib[k] * wi;
                    let ti = rb[k] * wi + ib[k] * wr;
                    rb[k] = ra[k] - tr;
                    ib[k] = ia[k] - ti;
                    ra[k] += tr;
                    ia[k] += ti;
                }
            }
            size *= 2;
        }
    }
}

/// Periodic Hann window of length `n`.
pub fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / n as f32).cos())
        .collect()
}

// ---------------------------------------------------------------------------
// Misc helpers
// ---------------------------------------------------------------------------

pub fn db_to_lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn lin_to_db(lin: f64) -> f64 {
    if lin <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * lin.log10()
    }
}

/// Format a dB value for reports ("-inf" for silence).
pub fn fmt_db(db: f64) -> String {
    if db.is_finite() {
        format!("{db:.2}")
    } else {
        "-inf".into()
    }
}

/// Replace non-finite floats by `None` so they serialize cleanly to JSON.
pub fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Order-preserving parallel map over a slice using scoped std threads (no extra
/// dependencies). Work is handed out item by item, so uneven items balance well; the
/// result vector is in input order, so output stays deterministic.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut parts: Vec<Vec<(usize, R)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= items.len() {
                            break done;
                        }
                        done.push((i, f(&items[i])));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("worker thread panicked"))
            .collect()
    });
    let mut slots: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    for part in parts.iter_mut() {
        for (i, r) in part.drain(..) {
            slots[i] = Some(r);
        }
    }
    slots
        .into_iter()
        .map(|r| r.expect("every item mapped"))
        .collect()
}

/// 64-bit FNV-1a hash (stable ids for banks etc.).
pub fn fnv1a64(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_roundtrip_pcm16_and_float_with_loops() {
        let mut w = Wav::new(22050, 2, vec![0.0, 0.5, -0.5, 1.0, -1.0, 0.25]);
        w.loops.push(LoopRegion { start: 0, end: 2 });
        let back = Wav::from_bytes(&w.to_bytes(SampleFormat::Float32)).unwrap();
        assert_eq!(back.samples, w.samples);
        assert_eq!(back.loops, w.loops);
        assert_eq!(back.source_format, SampleFormat::Float32);
        let back16 = Wav::from_bytes(&w.to_bytes(SampleFormat::Pcm16)).unwrap();
        assert_eq!(back16.frames(), 3);
        for (a, b) in back16.samples.iter().zip(&w.samples) {
            assert!((a - b).abs() < 1e-3);
        }
    }

    #[test]
    fn par_map_preserves_order() {
        let v: Vec<u64> = (0..1000).collect();
        let out = par_map(&v, |x| x * x + 1);
        assert_eq!(out, v.iter().map(|x| x * x + 1).collect::<Vec<_>>());
        assert!(par_map(&[] as &[u8], |x| *x).is_empty());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Wav::from_bytes(b"hello world, not a wav").is_err());
    }

    #[test]
    fn rng_is_deterministic_and_in_range() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..1000 {
            let x = a.next_f32();
            assert_eq!(x, b.next_f32());
            assert!((0.0..1.0).contains(&x));
        }
    }

    #[test]
    fn fft_is_bit_identical_to_strided_reference() {
        for n in [2usize, 8, 64, 1024] {
            let fft = Fft::new(n).unwrap();
            let mut rng = Rng::new(n as u64);
            let x: Vec<f32> = (0..n).map(|_| rng.bipolar()).collect();
            let (mut re, mut im) = (x.clone(), vec![0.0f32; n]);
            fft.forward(&mut re, &mut im);
            // Reference: textbook loop with strided twiddles.
            let cos: Vec<f32> = (0..n / 2)
                .map(|k| (2.0 * PI * k as f32 / n as f32).cos())
                .collect();
            let sin: Vec<f32> = (0..n / 2)
                .map(|k| -(2.0 * PI * k as f32 / n as f32).sin())
                .collect();
            let (mut r2, mut i2) = (x.clone(), vec![0.0f32; n]);
            let bits = n.trailing_zeros();
            for i in 0..n {
                let j = i.reverse_bits() >> (usize::BITS - bits);
                if j > i {
                    r2.swap(i, j);
                }
            }
            let mut size = 2;
            while size <= n {
                let (half, step) = (size / 2, n / size);
                for start in (0..n).step_by(size) {
                    for k in 0..half {
                        let (wr, wi) = (cos[k * step], sin[k * step]);
                        let (a, b) = (start + k, start + k + half);
                        let tr = r2[b] * wr - i2[b] * wi;
                        let ti = r2[b] * wi + i2[b] * wr;
                        r2[b] = r2[a] - tr;
                        i2[b] = i2[a] - ti;
                        r2[a] += tr;
                        i2[a] += ti;
                    }
                }
                size *= 2;
            }
            let bits_of = |v: &[f32]| v.iter().map(|f| f.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits_of(&re), bits_of(&r2), "re n={n}");
            assert_eq!(bits_of(&im), bits_of(&i2), "im n={n}");
        }
    }

    #[test]
    fn fft_finds_bin() {
        let n = 64;
        let fft = Fft::new(n).unwrap();
        let mut re: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * 5.0 * i as f32 / n as f32).cos())
            .collect();
        let mut im = vec![0.0; n];
        fft.forward(&mut re, &mut im);
        let mags: Vec<f32> = re.iter().zip(&im).map(|(r, i)| r.hypot(*i)).collect();
        let max = (0..n / 2)
            .max_by(|&a, &b| mags[a].total_cmp(&mags[b]))
            .unwrap();
        assert_eq!(max, 5);
        assert!((mags[5] - n as f32 / 2.0).abs() < 1e-3);
    }
}
