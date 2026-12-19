//! Onset detection (log-magnitude spectral flux), tempo estimation
//! (prior-weighted autocorrelation of the onset envelope) and beat-grid fitting.

use crate::common::{hann, AudioError, Fft, Result};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct TempoConfig {
    pub min_bpm: f64,
    pub max_bpm: f64,
    /// Centre of the log-normal tempo prior (BPM); 0 disables the prior.
    pub prior_bpm: f64,
    /// Onset-envelope frame rate in Hz.
    pub frame_rate: f64,
    /// Peak-picking sensitivity: threshold = local mean + delta * local std.
    pub delta: f32,
}

impl Default for TempoConfig {
    fn default() -> Self {
        TempoConfig {
            min_bpm: 60.0,
            max_bpm: 200.0,
            prior_bpm: 120.0,
            frame_rate: 100.0,
            delta: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TempoReport {
    pub bpm: f64,
    /// Normalised autocorrelation at the chosen lag (0..1).
    pub confidence: f64,
    pub onsets_s: Vec<f64>,
    pub beats_s: Vec<f64>,
    pub beat_offset_s: f64,
    pub duration_s: f64,
}

/// Spectral-flux onset envelope, one value per hop.
pub fn onset_envelope(x: &[f32], sample_rate: u32, frame_rate: f64) -> Result<Vec<f32>> {
    let hop = ((sample_rate as f64 / frame_rate).round() as usize).max(1);
    let n = (2 * hop).next_power_of_two().max(256);
    let fft = Fft::new(n)?;
    let win = hann(n);
    let frames = x.len() / hop;
    let (mut re, mut im) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut prev = vec![0.0f32; n / 2 + 1];
    let mut env = Vec::with_capacity(frames);
    for f in 0..frames {
        // Frame centred on f*hop, zero-padded at the edges.
        let start = (f * hop) as isize - (n / 2) as isize;
        // In-range part windowed, the rest zero (same values as a per-sample bounds test).
        let lo = (-start).clamp(0, n as isize) as usize;
        let hi = (x.len() as isize - start).clamp(lo as isize, n as isize) as usize;
        re[..lo].fill(0.0);
        if hi > lo {
            let src = &x[(start + lo as isize) as usize..(start + hi as isize) as usize];
            for ((r, &v), &w) in re[lo..hi].iter_mut().zip(src).zip(&win[lo..hi]) {
                *r = v * w;
            }
        }
        re[hi..].fill(0.0);
        im.fill(0.0);
        fft.forward(&mut re, &mut im);
        let mut flux = 0.0f32;
        for (k, p) in prev.iter_mut().enumerate() {
            let mag = (1.0 + 100.0 * re[k].hypot(im[k])).ln();
            flux += (mag - *p).max(0.0);
            *p = mag;
        }
        env.push(if f == 0 { 0.0 } else { flux });
    }
    Ok(env)
}

/// Adaptive-threshold peak picking on the onset envelope; returns frame indices.
pub fn pick_onsets(env: &[f32], delta: f32, min_gap: usize) -> Vec<usize> {
    let half = 8usize;
    let mut out: Vec<usize> = Vec::new();
    for i in 0..env.len() {
        let lo = i.saturating_sub(half);
        let hi = (i + half + 1).min(env.len());
        let w = &env[lo..hi];
        let mean = w.iter().sum::<f32>() / w.len() as f32;
        let var = w.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / w.len() as f32;
        let is_max = env[i.saturating_sub(3)..(i + 4).min(env.len())]
            .iter()
            .all(|&v| v <= env[i]);
        if is_max && env[i] > mean + delta * var.sqrt() && env[i] > 1e-6 {
            if let Some(&last) = out.last() {
                if i - last < min_gap {
                    continue;
                }
            }
            out.push(i);
        }
    }
    out
}

/// Estimate tempo (BPM, confidence, period in frames) from an onset envelope.
pub fn estimate_tempo(env: &[f32], cfg: &TempoConfig) -> Result<(f64, f64, f64)> {
    let fr = cfg.frame_rate;
    let min_lag = (60.0 * fr / cfg.max_bpm).floor().max(1.0) as usize;
    let max_lag = (60.0 * fr / cfg.min_bpm).ceil() as usize;
    if env.len() < 2 * max_lag + 2 {
        return Err(AudioError::Invalid(format!(
            "audio too short for tempo analysis (need at least {:.1} s)",
            (2 * max_lag + 2) as f64 / fr
        )));
    }
    let mean = env.iter().sum::<f32>() / env.len() as f32;
    let d: Vec<f64> = env.iter().map(|v| (v - mean) as f64).collect();
    let acf = |lag: usize| -> f64 {
        d.iter().zip(&d[lag..]).map(|(a, b)| a * b).sum::<f64>() / (d.len() - lag) as f64
    };
    let a0 = acf(0).max(1e-12);
    let raw: Vec<f64> = (0..=max_lag + 1).map(|l| acf(l) / a0).collect();
    let weight = |lag: f64| {
        if cfg.prior_bpm <= 0.0 {
            1.0
        } else {
            let bpm = 60.0 * fr / lag;
            (-0.5 * (bpm / cfg.prior_bpm).log2().powi(2)).exp()
        }
    };
    let best = (min_lag..=max_lag)
        .max_by(|&a, &b| (raw[a] * weight(a as f64)).total_cmp(&(raw[b] * weight(b as f64))))
        .unwrap_or(min_lag);
    // Parabolic refinement of the peak position.
    let (y0, y1, y2) = (raw[best - 1], raw[best], raw[best + 1]);
    let denom = y0 - 2.0 * y1 + y2;
    let shift = if denom.abs() > 1e-12 {
        (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let period = best as f64 + shift;
    Ok((60.0 * fr / period, y1.clamp(0.0, 1.0), period))
}

/// Best grid phase (in frames) for a given period, maximising envelope energy on beats.
pub fn fit_grid(env: &[f32], period: f64) -> f64 {
    let steps = (period * 4.0).ceil() as usize; // quarter-frame resolution
    let mut best = (0.0f64, f64::MIN);
    for s in 0..steps {
        let off = s as f64 / 4.0;
        let mut t = off;
        let mut score = 0.0f64;
        while (t.round() as usize) < env.len() {
            score += env[t.round() as usize] as f64;
            t += period;
        }
        if score > best.1 {
            best = (off, score);
        }
    }
    best.0
}

/// Full analysis of a mono signal.
pub fn analyze(x: &[f32], sample_rate: u32, cfg: &TempoConfig) -> Result<TempoReport> {
    let env = onset_envelope(x, sample_rate, cfg.frame_rate)?;
    let fr = cfg.frame_rate;
    let onsets = pick_onsets(&env, cfg.delta, (0.05 * fr).ceil() as usize);
    let (bpm, confidence, period) = estimate_tempo(&env, cfg)?;
    let offset = fit_grid(&env, period);
    let duration = x.len() as f64 / sample_rate as f64;
    let mut beats = Vec::new();
    let mut t = offset;
    while t / fr < duration {
        beats.push(t / fr);
        t += period;
    }
    Ok(TempoReport {
        bpm,
        confidence,
        onsets_s: onsets.iter().map(|&i| i as f64 / fr).collect(),
        beats_s: beats,
        beat_offset_s: offset / fr,
        duration_s: duration,
    })
}

/// Whether `bpm` matches `expected` within `tol`, optionally accepting half/double tempo.
pub fn bpm_matches(bpm: f64, expected: f64, tol: f64, allow_octave: bool) -> bool {
    let cands: &[f64] = if allow_octave {
        &[1.0, 0.5, 2.0]
    } else {
        &[1.0]
    };
    cands.iter().any(|m| (bpm - expected * m).abs() <= tol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Rng;

    fn click_track(bpm: f64, secs: f64, sr: u32, offset_s: f64) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        let mut x = vec![0.0f32; n];
        let mut r = Rng::new(1);
        let step = 60.0 / bpm;
        let mut t = offset_s;
        while t < secs {
            let i0 = (t * sr as f64) as usize;
            for k in 0..(sr as usize / 50) {
                if i0 + k < n {
                    x[i0 + k] = r.bipolar() * (1.0 - k as f32 / (sr as f32 / 50.0));
                }
            }
            t += step;
        }
        x
    }

    #[test]
    fn detects_click_track_tempo_and_onsets() {
        for bpm in [90.0, 120.0, 140.0] {
            let x = click_track(bpm, 12.0, 22050, 0.25);
            let r = analyze(&x, 22050, &TempoConfig::default()).unwrap();
            assert!(
                bpm_matches(r.bpm, bpm, 2.0, false),
                "expected {bpm}, got {}",
                r.bpm
            );
            assert!(r.onsets_s.len() as f64 >= 12.0 * bpm / 60.0 - 3.0);
            // First beat should align with a click (offset 0.25 s modulo the period).
            let period = 60.0 / bpm;
            let phase = (r.beat_offset_s - 0.25).rem_euclid(period);
            assert!(phase < 0.03 || period - phase < 0.03, "phase {phase}");
        }
    }

    #[test]
    fn octave_matching_and_short_input() {
        assert!(bpm_matches(60.5, 120.0, 1.0, true));
        assert!(!bpm_matches(60.5, 120.0, 1.0, false));
        let x = vec![0.0f32; 22050];
        assert!(analyze(&x, 22050, &TempoConfig::default()).is_err());
    }
}
