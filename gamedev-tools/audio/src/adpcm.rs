//! IMA-ADPCM (Microsoft WAV flavour, format tag 0x11) encoder and decoder.
//!
//! Block layout per channel: a 4-byte header (first sample as i16, step index,
//! reserved byte) followed by interleaved 4-byte groups of eight 4-bit codes.
//! A `fact` chunk carries the exact frame count so the padded last block is trimmed.

use crate::common::{build_riff, f32_to_i16, parse_fmt, riff_chunks, AudioError, Result, Wav};
use serde::Serialize;

const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Predictor state of one channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    pub predictor: i32,
    pub index: i32,
}

impl State {
    /// Apply a 4-bit code, returning the reconstructed sample.
    pub fn decode(&mut self, code: u8) -> i16 {
        let step = STEP_TABLE[self.index as usize];
        let mut diff = step >> 3;
        if code & 4 != 0 {
            diff += step;
        }
        if code & 2 != 0 {
            diff += step >> 1;
        }
        if code & 1 != 0 {
            diff += step >> 2;
        }
        self.predictor = if code & 8 != 0 {
            self.predictor - diff
        } else {
            self.predictor + diff
        }
        .clamp(-32768, 32767);
        self.index = (self.index + INDEX_TABLE[code as usize & 15]).clamp(0, 88);
        self.predictor as i16
    }

    /// Quantise `sample` to a 4-bit code and update the state like a decoder would.
    pub fn encode(&mut self, sample: i16) -> u8 {
        let step = STEP_TABLE[self.index as usize];
        let mut diff = sample as i32 - self.predictor;
        let mut code = 0u8;
        if diff < 0 {
            code = 8;
            diff = -diff;
        }
        let mut temp = step;
        for bit in [4u8, 2, 1] {
            if diff >= temp {
                code |= bit;
                diff -= temp;
            }
            temp >>= 1;
        }
        self.decode(code);
        code
    }
}

/// Typical block size: 256 bytes per channel per 11025 Hz.
pub fn default_block_align(sample_rate: u32, channels: u16) -> u16 {
    let mult = (sample_rate / 11025).clamp(1, 8) as u16;
    256 * channels * mult
}

pub fn samples_per_block(block_align: u16, channels: u16) -> usize {
    let ch = channels as usize;
    (block_align as usize - 4 * ch) * 2 / ch + 1
}

/// Encode interleaved 16-bit PCM into IMA-ADPCM blocks.
pub fn encode(pcm: &[i16], channels: u16, block_align: u16) -> Result<Vec<u8>> {
    let ch = channels as usize;
    if ch == 0
        || block_align as usize <= 4 * ch
        || !(block_align as usize - 4 * ch).is_multiple_of(4 * ch)
    {
        return Err(AudioError::Invalid(format!(
            "block align {block_align} invalid for {ch} channel(s)"
        )));
    }
    let spb = samples_per_block(block_align, channels);
    let frames = pcm.len() / ch;
    let blocks = frames.div_ceil(spb).max(1);
    let mut out = Vec::with_capacity(blocks * block_align as usize);
    let mut states = vec![State::default(); ch];
    let sample = |f: usize, c: usize| if f < frames { pcm[f * ch + c] } else { 0 };
    for b in 0..blocks {
        let base = b * spb;
        for (c, st) in states.iter_mut().enumerate() {
            let first = sample(base, c);
            st.predictor = first as i32;
            out.extend_from_slice(&first.to_le_bytes());
            out.push(st.index as u8);
            out.push(0);
        }
        // Groups of 8 samples per channel, channels interleaved per group.
        for g in 0..(spb - 1) / 8 {
            for (c, st) in states.iter_mut().enumerate() {
                for pair in 0..4 {
                    let f0 = base + 1 + g * 8 + pair * 2;
                    let lo = st.encode(sample(f0, c));
                    let hi = st.encode(sample(f0 + 1, c));
                    out.push(lo | (hi << 4));
                }
            }
        }
    }
    Ok(out)
}

/// Decode IMA-ADPCM blocks into interleaved 16-bit PCM (`frames` limits the output).
pub fn decode(data: &[u8], channels: u16, block_align: u16, frames: usize) -> Result<Vec<i16>> {
    let ch = channels as usize;
    if ch == 0 || block_align as usize <= 4 * ch {
        return Err(AudioError::Invalid("invalid ADPCM block layout".into()));
    }
    let spb = samples_per_block(block_align, channels);
    let mut out = vec![0i16; data.len() / block_align as usize * spb * ch];
    let mut states = vec![State::default(); ch];
    for (b, block) in data.chunks_exact(block_align as usize).enumerate() {
        let base = b * spb;
        for (c, st) in states.iter_mut().enumerate() {
            let h = &block[c * 4..c * 4 + 4];
            st.predictor = i16::from_le_bytes([h[0], h[1]]) as i32;
            st.index = (h[2] as i32).clamp(0, 88);
            out[base * ch + c] = st.predictor as i16;
        }
        let body = &block[4 * ch..];
        for (gi, group) in body.chunks_exact(4 * ch).enumerate() {
            for (c, st) in states.iter_mut().enumerate() {
                for (k, byte) in group[c * 4..c * 4 + 4].iter().enumerate() {
                    let f = base + 1 + gi * 8 + k * 2;
                    out[f * ch + c] = st.decode(byte & 15);
                    out[(f + 1) * ch + c] = st.decode(byte >> 4);
                }
            }
        }
    }
    out.truncate(frames.min(out.len() / ch) * ch);
    Ok(out)
}

/// Encode a WAV into an IMA-ADPCM RIFF file.
pub fn encode_wav(wav: &Wav, block_align: Option<u16>) -> Result<Vec<u8>> {
    let ba = block_align.unwrap_or_else(|| default_block_align(wav.sample_rate, wav.channels));
    let pcm: Vec<i16> = wav.samples.iter().map(|&s| f32_to_i16(s)).collect();
    let data = encode(&pcm, wav.channels, ba)?;
    let spb = samples_per_block(ba, wav.channels) as u16;
    let mut fmt = Vec::with_capacity(20);
    fmt.extend_from_slice(&0x11u16.to_le_bytes());
    fmt.extend_from_slice(&wav.channels.to_le_bytes());
    fmt.extend_from_slice(&wav.sample_rate.to_le_bytes());
    let avg = (wav.sample_rate as u64 * ba as u64 / spb as u64) as u32;
    fmt.extend_from_slice(&avg.to_le_bytes());
    fmt.extend_from_slice(&ba.to_le_bytes());
    fmt.extend_from_slice(&4u16.to_le_bytes());
    fmt.extend_from_slice(&2u16.to_le_bytes());
    fmt.extend_from_slice(&spb.to_le_bytes());
    let fact = (wav.frames() as u32).to_le_bytes().to_vec();
    Ok(build_riff(
        b"WAVE",
        &[(*b"fmt ", fmt), (*b"fact", fact), (*b"data", data)],
    ))
}

/// Decode an IMA-ADPCM RIFF file into a WAV.
pub fn decode_wav(bytes: &[u8]) -> Result<Wav> {
    let chunks = riff_chunks(bytes)?;
    let find = |id: &[u8; 4]| chunks.iter().find(|c| &c.id == id).map(|c| c.data);
    let f = parse_fmt(find(b"fmt ").ok_or_else(|| AudioError::Wav("missing fmt chunk".into()))?)?;
    if f.format != 0x11 || f.bits != 4 {
        return Err(AudioError::Wav(format!(
            "not IMA-ADPCM (format tag {:#x}, {} bits)",
            f.format, f.bits
        )));
    }
    if f.ext_word != 0 && f.ext_word as usize != samples_per_block(f.block_align, f.channels) {
        return Err(AudioError::Wav(
            "samples-per-block does not match block align".into(),
        ));
    }
    let data = find(b"data").ok_or_else(|| AudioError::Wav("missing data chunk".into()))?;
    let frames = find(b"fact")
        .filter(|d| d.len() >= 4)
        .map(|d| u32::from_le_bytes([d[0], d[1], d[2], d[3]]) as usize)
        .unwrap_or(usize::MAX);
    let pcm = decode(data, f.channels, f.block_align, frames)?;
    Ok(Wav::new(
        f.sample_rate,
        f.channels,
        pcm.iter().map(|&s| s as f32 / 32768.0).collect(),
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct Quality {
    pub snr_db: f64,
    pub max_abs_error: f64,
    pub compression_ratio: f64,
}

/// Compare a decoded signal with its source (both interleaved, same layout).
pub fn quality(src: &[f32], decoded: &[f32], encoded_bytes: usize) -> Quality {
    let (mut sig, mut noise, mut max_err) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in src.iter().zip(decoded) {
        let a = f32_to_i16(*a) as f64 / 32768.0;
        let e = a - *b as f64;
        sig += a * a;
        noise += e * e;
        max_err = max_err.max(e.abs());
    }
    let snr = if noise == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (sig / noise).log10()
    };
    Quality {
        snr_db: snr,
        max_abs_error: max_err,
        compression_ratio: (src.len() * 2) as f64 / encoded_bytes.max(1) as f64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, ch: u16) -> Wav {
        let mut s = Vec::new();
        for i in 0..frames {
            for c in 0..ch {
                let f = 440.0 * (c + 1) as f32;
                s.push(0.5 * (2.0 * std::f32::consts::PI * f * i as f32 / 22050.0).sin());
            }
        }
        Wav::new(22050, ch, s)
    }

    #[test]
    fn roundtrip_mono_and_stereo_has_good_snr() {
        for ch in [1u16, 2] {
            let w = tone(10_001, ch);
            let bytes = encode_wav(&w, None).unwrap();
            let d = decode_wav(&bytes).unwrap();
            assert_eq!(d.frames(), w.frames());
            assert_eq!(d.channels, ch);
            let q = quality(&w.samples, &d.samples, bytes.len());
            assert!(q.snr_db > 25.0, "ch {ch}: snr {}", q.snr_db);
            assert!(q.compression_ratio > 3.5);
        }
    }

    #[test]
    fn block_math_and_validation() {
        assert_eq!(samples_per_block(512, 1), 1017);
        assert_eq!(samples_per_block(1024, 2), 1017);
        assert!(encode(&[0; 10], 1, 6).is_err());
        let w = Wav::new(8000, 1, vec![0.0; 10]);
        assert!(decode_wav(&w.to_bytes(crate::common::SampleFormat::Pcm16)).is_err());
    }

    #[test]
    fn encoder_tracks_constant_signal() {
        let mut st = State::default();
        for _ in 0..200 {
            st.encode(10_000);
        }
        assert!(
            (st.predictor - 10_000).abs() < 200,
            "predictor {}",
            st.predictor
        );
    }
}
