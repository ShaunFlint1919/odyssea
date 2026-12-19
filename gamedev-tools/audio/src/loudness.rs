//! ITU-R BS.1770-4 / EBU R128 style loudness measurement.
//!
//! * K-weighting (high-shelf + RLB high-pass biquads, coefficients derived for any
//!   sample rate),
//! * 400 ms blocks with 75 % overlap, absolute gate at -70 LUFS and relative gate
//!   at -10 LU,
//! * true-peak estimate through 4x polyphase windowed-sinc oversampling.

use crate::common::{lin_to_db, AudioError, Result, Wav};
use serde::Serialize;
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn process(&mut self, x: f64) -> f64 {
        // Transposed direct form II.
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The two K-weighting stages for a given sample rate.
fn k_weighting(fs: f64) -> [Biquad; 2] {
    // Stage 1: high shelf (+4 dB above ~1.7 kHz).
    let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    // Stage 2: RLB high-pass at ~38 Hz.
    let (f0, q) = (38.13547087602444, 0.5003270373238773);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    [shelf, hp]
}

/// Channel weights per BS.1770 (5.1 layout: L R C LFE Ls Rs).
fn channel_weight(ch: usize, channels: usize) -> f64 {
    if channels == 6 {
        [1.0, 1.0, 1.0, 0.0, 1.41, 1.41][ch]
    } else {
        1.0
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LoudnessReport {
    /// Gated integrated loudness in LUFS (None = silent / fully gated).
    pub integrated_lufs: Option<f64>,
    /// Highest momentary (400 ms) loudness.
    pub max_momentary_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
    pub blocks: usize,
    pub gated_blocks: usize,
}

fn block_loudness(ms: f64) -> f64 {
    if ms <= 0.0 {
        f64::NEG_INFINITY
    } else {
        -0.691 + 10.0 * ms.log10()
    }
}

/// Measure loudness and peaks of a WAV.
pub fn measure(wav: &Wav) -> Result<LoudnessReport> {
    let ch = wav.channels as usize;
    let frames = wav.frames();
    if frames == 0 {
        return Err(AudioError::Invalid("empty audio".into()));
    }
    let fs = wav.sample_rate as f64;
    // Per-channel weighted squares accumulated into 100 ms sub-blocks.
    let step = ((fs * 0.1).round() as usize).max(1);
    let n_sub = frames.div_ceil(step);
    let mut sub = vec![0.0f64; n_sub];
    for c in 0..ch {
        let w = channel_weight(c, ch);
        if w == 0.0 {
            continue;
        }
        let mut f = k_weighting(fs);
        // Walk sub-block by sub-block (no per-sample division); same accumulation order.
        for (b, acc) in sub.iter_mut().enumerate() {
            let lo = b * step;
            let hi = (lo + step).min(frames);
            for i in lo..hi {
                let x = wav.samples[i * ch + c] as f64;
                let s1 = f[0].process(x);
                let y = f[1].process(s1);
                *acc += w * y * y;
            }
        }
    }
    // 400 ms blocks = 4 consecutive sub-blocks (75 % overlap).
    let block_len = 4 * step;
    let mut blocks: Vec<f64> = if frames >= block_len {
        sub.windows(4)
            .take(frames.saturating_sub(block_len) / step + 1)
            .map(|w| w.iter().sum::<f64>() / block_len as f64)
            .collect()
    } else {
        Vec::new()
    };
    if blocks.is_empty() {
        // Shorter than one block: treat the whole file as one block.
        blocks.push(sub.iter().sum::<f64>() / frames as f64);
    }
    let abs_gated: Vec<f64> = blocks
        .iter()
        .copied()
        .filter(|&z| block_loudness(z) > -70.0)
        .collect();
    let (integrated, gated) = if abs_gated.is_empty() {
        (f64::NEG_INFINITY, 0)
    } else {
        let rel = block_loudness(abs_gated.iter().sum::<f64>() / abs_gated.len() as f64) - 10.0;
        let pass: Vec<f64> = abs_gated
            .into_iter()
            .filter(|&z| block_loudness(z) > rel)
            .collect();
        let n = pass.len();
        (
            block_loudness(pass.iter().sum::<f64>() / n.max(1) as f64),
            n,
        )
    };
    let max_m = blocks
        .iter()
        .map(|&z| block_loudness(z))
        .fold(f64::NEG_INFINITY, f64::max);
    Ok(LoudnessReport {
        integrated_lufs: crate::common::finite(integrated),
        max_momentary_lufs: crate::common::finite(max_m),
        true_peak_dbtp: crate::common::finite(lin_to_db(true_peak(wav) as f64)),
        sample_peak_dbfs: crate::common::finite(lin_to_db(wav.peak() as f64)),
        blocks: blocks.len(),
        gated_blocks: gated,
    })
}

const OVERSAMPLE: usize = 4;
const TAPS_PER_PHASE: usize = 12;

/// Polyphase low-pass (windowed sinc) for 4x interpolation; `[phase][tap]`.
fn interp_filter() -> [[f32; TAPS_PER_PHASE]; OVERSAMPLE] {
    let total = OVERSAMPLE * TAPS_PER_PHASE;
    let mut h = [[0.0f32; TAPS_PER_PHASE]; OVERSAMPLE];
    let center = (total - 1) as f64 / 2.0;
    for n in 0..total {
        let x = (n as f64 - center) / OVERSAMPLE as f64;
        let sinc = if x.abs() < 1e-12 {
            1.0
        } else {
            (PI * x).sin() / (PI * x)
        };
        let win = 0.5 - 0.5 * (2.0 * PI * (n as f64 + 0.5) / total as f64).cos();
        h[n % OVERSAMPLE][n / OVERSAMPLE] = (sinc * win) as f32;
    }
    // Normalise each phase to unity DC gain.
    for phase in h.iter_mut() {
        let s: f32 = phase.iter().sum();
        phase.iter_mut().for_each(|v| *v /= s);
    }
    h
}

/// Estimated true peak (linear) via 4x oversampling.
///
/// Each channel is copied into a zero-padded contiguous buffer so the interpolator
/// output at step `i`, phase `p` is `sum_t h[p][t] * y[i + TAPS - 1 - t]` (summed in tap
/// order, exactly like a ring-buffer FIR). Several consecutive steps are computed side
/// by side (independent sums, so they vectorise); the running maximum of `|acc|` is
/// order-independent, so the result is bit-identical to a sample-by-sample loop.
pub fn true_peak(wav: &Wav) -> f32 {
    const LANES: usize = 8;
    let ch = wav.channels as usize;
    let h = interp_filter();
    let mut peak = wav.peak();
    let frames = wav.frames();
    // Steps 0..frames + TAPS (the filter is flushed with TAPS zeros), rounded up to LANES;
    // extra steps only see zero padding and produce 0, which cannot raise the peak.
    let steps = (frames + TAPS_PER_PHASE).div_ceil(LANES) * LANES;
    let mut y: Vec<f32> = Vec::with_capacity(steps + TAPS_PER_PHASE);
    let mut lane_peak = [0.0f32; LANES];
    for c in 0..ch {
        y.clear();
        y.resize(TAPS_PER_PHASE - 1, 0.0);
        y.extend(wav.samples.iter().skip(c).step_by(ch).take(frames));
        y.resize(steps + TAPS_PER_PHASE, 0.0);
        for i0 in (0..steps).step_by(LANES) {
            let win = &y[i0..i0 + LANES + TAPS_PER_PHASE - 1];
            for phase in &h {
                let mut acc = [0.0f32; LANES];
                for t in 0..TAPS_PER_PHASE {
                    let coef = phase[t];
                    let src = &win[TAPS_PER_PHASE - 1 - t..TAPS_PER_PHASE - 1 - t + LANES];
                    for l in 0..LANES {
                        acc[l] += coef * src[l];
                    }
                }
                for l in 0..LANES {
                    lane_peak[l] = lane_peak[l].max(acc[l].abs());
                }
            }
        }
    }
    for l in lane_peak {
        peak = peak.max(l);
    }
    peak
}

#[derive(Debug, Clone, Serialize)]
pub struct NormalizePlan {
    pub gain_db: f64,
    pub peak_limited: bool,
    pub expected_lufs: Option<f64>,
    pub expected_true_peak_dbtp: Option<f64>,
}

/// Gain needed to reach `target_lufs` without pushing the true peak above `ceiling_dbtp`.
pub fn plan_normalize(rep: &LoudnessReport, target_lufs: f64, ceiling_dbtp: f64) -> NormalizePlan {
    let Some(lufs) = rep.integrated_lufs else {
        return NormalizePlan {
            gain_db: 0.0,
            peak_limited: false,
            expected_lufs: None,
            expected_true_peak_dbtp: rep.true_peak_dbtp,
        };
    };
    let mut gain = target_lufs - lufs;
    let mut limited = false;
    if let Some(tp) = rep.true_peak_dbtp {
        if tp + gain > ceiling_dbtp {
            gain = ceiling_dbtp - tp;
            limited = true;
        }
    }
    NormalizePlan {
        gain_db: gain,
        peak_limited: limited,
        expected_lufs: Some(lufs + gain),
        expected_true_peak_dbtp: rep.true_peak_dbtp.map(|t| t + gain),
    }
}

/// Apply a gain in dB to every sample.
pub fn apply_gain(wav: &mut Wav, gain_db: f64) {
    let g = crate::common::db_to_lin(gain_db) as f32;
    wav.samples.iter_mut().for_each(|s| *s *= g);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The original ring-buffer true-peak loop, kept as a bit-exact reference.
    fn true_peak_reference(wav: &Wav) -> f32 {
        let ch = wav.channels as usize;
        let h = interp_filter();
        let mut hist = [0.0f32; TAPS_PER_PHASE];
        let mut peak = wav.peak();
        for c in 0..ch {
            hist.fill(0.0);
            let mut pos = 0usize;
            let frames = wav.frames();
            for i in 0..frames + TAPS_PER_PHASE {
                let x = if i < frames {
                    wav.samples[i * ch + c]
                } else {
                    0.0
                };
                hist[pos] = x;
                pos = (pos + 1) % TAPS_PER_PHASE;
                for phase in &h {
                    let mut acc = 0.0f32;
                    for (t, coef) in phase.iter().enumerate() {
                        acc += coef * hist[(pos + TAPS_PER_PHASE - 1 - t) % TAPS_PER_PHASE];
                    }
                    peak = peak.max(acc.abs());
                }
            }
        }
        peak
    }

    #[test]
    fn true_peak_matches_reference_bits() {
        let mut r = crate::common::Rng::new(11);
        for (ch, n) in [(1u16, 1usize), (1, 37), (2, 1000), (6, 129)] {
            let s: Vec<f32> = (0..n * ch as usize)
                .map(|i| (i as f32 * 0.31).sin() * 0.9 + r.bipolar() * 0.1)
                .collect();
            let w = Wav::new(48000, ch, s);
            assert_eq!(true_peak(&w).to_bits(), true_peak_reference(&w).to_bits());
        }
    }

    fn sine(freq: f32, amp: f32, secs: f32, sr: u32, ch: u16) -> Wav {
        let n = (secs * sr as f32) as usize;
        let mut s = Vec::with_capacity(n * ch as usize);
        for i in 0..n {
            let v = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin();
            for _ in 0..ch {
                s.push(v);
            }
        }
        Wav::new(sr, ch, s)
    }

    #[test]
    fn full_scale_1k_sine_is_about_minus_3_lufs() {
        // BS.1770 reference: a 0 dBFS 997 Hz sine in one channel reads -3.01 LUFS.
        let r = measure(&sine(997.0, 1.0, 3.0, 48000, 1)).unwrap();
        let l = r.integrated_lufs.unwrap();
        assert!((l + 3.01).abs() < 0.1, "got {l}");
        let r44 = measure(&sine(997.0, 1.0, 3.0, 44100, 1)).unwrap();
        assert!((r44.integrated_lufs.unwrap() + 3.01).abs() < 0.1);
    }

    #[test]
    fn stereo_adds_3db_and_gain_shifts_loudness() {
        let mut w = sine(1000.0, 0.5, 2.0, 48000, 2);
        let a = measure(&w).unwrap().integrated_lufs.unwrap();
        // -6.02 dB amplitude, +3.01 dB for two channels => about -6.0 LUFS.
        assert!((a + 6.02).abs() < 0.15, "got {a}");
        apply_gain(&mut w, -10.0);
        let b = measure(&w).unwrap().integrated_lufs.unwrap();
        assert!((a - b - 10.0).abs() < 0.01);
    }

    #[test]
    fn silence_is_gated_and_true_peak_exceeds_sample_peak() {
        let r = measure(&Wav::new(48000, 1, vec![0.0; 48000])).unwrap();
        assert!(r.integrated_lufs.is_none());
        // fs/4 sine sampled at 45 degrees: sample peak 0.707, true peak 1.0.
        let s: Vec<f32> = (0..4800)
            .map(|i| (std::f32::consts::FRAC_PI_2 * i as f32 + std::f32::consts::FRAC_PI_4).sin())
            .collect();
        let w = Wav::new(48000, 1, s);
        let tp = true_peak(&w);
        assert!(w.peak() < 0.71 && tp > 0.95, "tp {tp}");
    }

    #[test]
    fn normalize_plan_respects_ceiling() {
        let rep = LoudnessReport {
            integrated_lufs: Some(-30.0),
            max_momentary_lufs: Some(-28.0),
            true_peak_dbtp: Some(-3.0),
            sample_peak_dbfs: Some(-3.0),
            blocks: 10,
            gated_blocks: 10,
        };
        let p = plan_normalize(&rep, -16.0, -1.0);
        assert!(p.peak_limited);
        assert!((p.gain_db - 2.0).abs() < 1e-9);
        let p = plan_normalize(&rep, -32.0, -1.0);
        assert!(!p.peak_limited && (p.gain_db + 2.0).abs() < 1e-9);
    }
}
