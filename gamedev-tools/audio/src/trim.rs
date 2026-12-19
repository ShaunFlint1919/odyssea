//! Silence trimming, fades and DC-offset removal.

use crate::common::{db_to_lin, Wav};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum FadeCurve {
    Linear,
    EqualPower,
    SCurve,
}

impl FadeCurve {
    /// Gain for progress `t` in [0, 1] (0 = silent, 1 = full).
    pub fn gain(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            FadeCurve::Linear => t,
            FadeCurve::EqualPower => (t * std::f32::consts::FRAC_PI_2).sin(),
            FadeCurve::SCurve => t * t * (3.0 - 2.0 * t),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub frames: usize,
    /// First and last frame above the threshold (None if everything is silent).
    pub first_sound: Option<usize>,
    pub last_sound: Option<usize>,
    pub leading_silence_ms: f64,
    pub trailing_silence_ms: f64,
    pub dc_offset: Vec<f32>,
    pub peak: f32,
}

/// Locate sound boundaries and DC offsets (per-channel mean). A frame counts as sound
/// when any channel deviates from its median level by more than `threshold_db` dBFS.
pub fn analyze(wav: &Wav, threshold_db: f64) -> Analysis {
    let ch = wav.channels as usize;
    let thr = db_to_lin(threshold_db) as f32;
    let frames = wav.frames();
    let mut sums = vec![0.0f64; ch];
    for frame in wav.samples.chunks_exact(ch) {
        for (d, s) in sums.iter_mut().zip(frame) {
            *d += *s as f64;
        }
    }
    let dc: Vec<f32> = sums
        .iter()
        .map(|d| (d / frames.max(1) as f64) as f32)
        .collect();
    // The silence baseline is the per-channel median: robust to the program
    // material's own asymmetry, and equal to a constant offset in padded files.
    let mut scratch = Vec::with_capacity(frames);
    let baseline: Vec<f32> = (0..ch)
        .map(|c| {
            scratch.clear();
            scratch.extend(wav.samples.iter().skip(c).step_by(ch).copied());
            if scratch.is_empty() {
                return 0.0;
            }
            let mid = scratch.len() / 2;
            *scratch.select_nth_unstable_by(mid, f32::total_cmp).1
        })
        .collect();
    let loud = |f: usize| {
        wav.samples[f * ch..(f + 1) * ch]
            .iter()
            .zip(&baseline)
            .any(|(s, m)| (s - m).abs() > thr)
    };
    let first = (0..frames).find(|&f| loud(f));
    let last = (0..frames).rev().find(|&f| loud(f));
    let ms = |n: usize| n as f64 * 1000.0 / wav.sample_rate as f64;
    Analysis {
        frames,
        first_sound: first,
        last_sound: last,
        leading_silence_ms: ms(first.unwrap_or(frames)),
        trailing_silence_ms: ms(last.map_or(frames, |l| frames - 1 - l)),
        dc_offset: dc,
        peak: wav.peak(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum DcMode {
    Off,
    /// Subtract the per-channel mean.
    Mean,
    /// DC-blocking one-pole high-pass (~10 Hz); handles drifting offsets.
    Highpass,
}

#[derive(Debug, Clone)]
pub struct TrimOptions {
    pub threshold_db: f64,
    pub pad_start_ms: f64,
    pub pad_end_ms: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
    pub curve: FadeCurve,
    pub dc: DcMode,
}

/// Remove DC in place.
pub fn remove_dc(wav: &mut Wav, mode: DcMode, means: &[f32]) {
    let ch = wav.channels as usize;
    match mode {
        DcMode::Off => {}
        DcMode::Mean => {
            for frame in wav.samples.chunks_exact_mut(ch) {
                for (s, m) in frame.iter_mut().zip(means) {
                    *s -= m;
                }
            }
        }
        DcMode::Highpass => {
            let r = 1.0 - 2.0 * std::f32::consts::PI * 10.0 / wav.sample_rate as f32;
            let frames = wav.frames();
            for (c, &mean) in means.iter().enumerate().take(ch) {
                // Prime the filter with the mean so the start does not jump.
                let (mut x1, mut y1) = (mean, 0.0f32);
                for f in 0..frames {
                    let x = wav.samples[f * ch + c];
                    let y = x - x1 + r * y1;
                    x1 = x;
                    y1 = y;
                    wav.samples[f * ch + c] = y;
                }
            }
        }
    }
}

/// Trim, de-DC and fade. Returns the analysis of the input.
///
/// DC is measured on the kept region, so silence padding cannot bias the estimate.
pub fn process(wav: &mut Wav, opt: &TrimOptions) -> Analysis {
    let a = analyze(wav, opt.threshold_db);
    let ch = wav.channels as usize;
    let sr = wav.sample_rate as f64;
    let frames_of = |ms: f64| (ms.max(0.0) / 1000.0 * sr).round() as usize;
    let (start, end) = match (a.first_sound, a.last_sound) {
        (Some(f), Some(l)) => (
            f.saturating_sub(frames_of(opt.pad_start_ms)),
            (l + 1 + frames_of(opt.pad_end_ms)).min(a.frames),
        ),
        _ => (0, 0),
    };
    wav.samples.copy_within(start * ch..end * ch, 0);
    wav.samples.truncate((end - start) * ch);
    let n = end - start;
    let mut means = vec![0.0f64; ch];
    for frame in wav.samples.chunks_exact(ch) {
        for (m, s) in means.iter_mut().zip(frame) {
            *m += *s as f64;
        }
    }
    let means: Vec<f32> = means.iter().map(|m| (m / n.max(1) as f64) as f32).collect();
    remove_dc(wav, opt.dc, &means);
    let fi = frames_of(opt.fade_in_ms).min(n);
    let fo = frames_of(opt.fade_out_ms).min(n);
    for f in 0..fi {
        let g = opt.curve.gain(f as f32 / fi as f32);
        wav.samples[f * ch..(f + 1) * ch]
            .iter_mut()
            .for_each(|s| *s *= g);
    }
    for k in 0..fo {
        let f = n - 1 - k;
        let g = opt.curve.gain(k as f32 / fo as f32);
        wav.samples[f * ch..(f + 1) * ch]
            .iter_mut()
            .for_each(|s| *s *= g);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn padded() -> Wav {
        // Constant DC offset of 0.1 over the whole file, silence around the tone.
        let mut s = vec![0.1f32; 1000];
        s.extend((0..1000).map(|i| 0.5 * ((i as f32) * 0.1).sin() + 0.1));
        s.extend(vec![0.1f32; 500]);
        Wav::new(1000, 1, s)
    }

    #[test]
    fn analysis_finds_silence_and_dc() {
        let a = analyze(&padded(), -40.0);
        assert!(a.first_sound.unwrap() >= 1000 && a.first_sound.unwrap() < 1010);
        assert!((a.leading_silence_ms - 1000.0).abs() < 10.0);
        assert!((a.trailing_silence_ms - 500.0).abs() < 10.0);
        assert!(a.dc_offset[0] > 0.03);
    }

    #[test]
    fn process_trims_fades_and_removes_dc() {
        let mut w = padded();
        let opt = TrimOptions {
            threshold_db: -40.0,
            pad_start_ms: 0.0,
            pad_end_ms: 0.0,
            fade_in_ms: 10.0,
            fade_out_ms: 10.0,
            curve: FadeCurve::Linear,
            dc: DcMode::Mean,
        };
        process(&mut w, &opt);
        assert!(w.frames() <= 1000 && w.frames() > 980);
        assert_eq!(w.samples[0], 0.0, "fade-in starts at zero");
        let after = analyze(&w, -40.0);
        assert!(after.dc_offset[0].abs() < 0.02);
    }

    #[test]
    fn curves_hit_endpoints() {
        for c in [FadeCurve::Linear, FadeCurve::EqualPower, FadeCurve::SCurve] {
            assert_eq!(c.gain(0.0), 0.0);
            assert!((c.gain(1.0) - 1.0).abs() < 1e-6);
        }
    }
}
