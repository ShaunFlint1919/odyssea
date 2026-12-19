//! Parametric retro sound-effect synthesizer.
//!
//! A single voice: oscillator (square/saw/sine/triangle/noise) with pitch slide,
//! acceleration, arpeggio jump and vibrato, a duty sweep, an AR-style envelope with
//! "punch", a resonant state-variable low-pass, a one-pole high-pass, optional
//! bit-crushing and retriggering. Presets draw their parameters from seeded ranges,
//! so `(preset, seed)` always produces the same sound.

use crate::common::{AudioError, Result, Rng};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Waveform {
    Square,
    Saw,
    Sine,
    Triangle,
    Noise,
}

/// Every knob of the synthesizer. Times are seconds, pitches Hz/octaves/semitones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SynthParams {
    pub wave: Waveform,
    pub freq_hz: f32,
    /// The sound stops once a downward slide falls below this frequency.
    pub freq_min_hz: f32,
    /// Pitch slide in octaves per second.
    pub slide: f32,
    /// Change of slide in octaves per second squared.
    pub slide_accel: f32,
    pub vibrato_semitones: f32,
    pub vibrato_hz: f32,
    /// Pitch jump applied after `arp_time_s` (0 = off).
    pub arp_semitones: f32,
    pub arp_time_s: f32,
    /// Square-wave duty cycle (0..1) and its change per second.
    pub duty: f32,
    pub duty_sweep: f32,
    pub attack_s: f32,
    pub sustain_s: f32,
    /// Extra level at the start of the sustain stage, fading out over it (0..1).
    pub punch: f32,
    pub decay_s: f32,
    /// Low-pass cutoff (0 = off) and resonance (0..1).
    pub lowpass_hz: f32,
    pub resonance: f32,
    /// High-pass cutoff (0 = off).
    pub highpass_hz: f32,
    /// Amount of white noise mixed onto a tonal waveform (0..1).
    pub noise_mix: f32,
    /// Bit depth for crushing (0 = off).
    pub crush_bits: u32,
    /// Restart pitch/duty modulation every N seconds (0 = off).
    pub retrigger_s: f32,
    pub volume_db: f32,
}

impl Default for SynthParams {
    fn default() -> Self {
        SynthParams {
            wave: Waveform::Square,
            freq_hz: 440.0,
            freq_min_hz: 20.0,
            slide: 0.0,
            slide_accel: 0.0,
            vibrato_semitones: 0.0,
            vibrato_hz: 6.0,
            arp_semitones: 0.0,
            arp_time_s: 0.0,
            duty: 0.5,
            duty_sweep: 0.0,
            attack_s: 0.005,
            sustain_s: 0.1,
            punch: 0.0,
            decay_s: 0.2,
            lowpass_hz: 0.0,
            resonance: 0.0,
            highpass_hz: 0.0,
            noise_mix: 0.0,
            crush_bits: 0,
            retrigger_s: 0.0,
            volume_db: -6.0,
        }
    }
}

pub const PRESETS: &[&str] = &[
    "jump",
    "coin",
    "explosion",
    "laser",
    "hit",
    "powerup",
    "blip",
    "footstep",
];

/// Build a preset's parameters, varied deterministically by `seed`.
pub fn preset(name: &str, seed: u64) -> Result<SynthParams> {
    let mut r = Rng::new(seed ^ crate::common::fnv1a64(name));
    let d = SynthParams::default();
    let p = match name {
        "jump" => SynthParams {
            wave: Waveform::Square,
            freq_hz: r.range(250.0, 450.0),
            slide: r.range(2.0, 5.0),
            duty: r.range(0.2, 0.5),
            attack_s: 0.0,
            sustain_s: r.range(0.05, 0.12),
            decay_s: r.range(0.08, 0.2),
            lowpass_hz: r.range(4000.0, 9000.0),
            ..d
        },
        "coin" => SynthParams {
            wave: if r.next_f32() < 0.5 {
                Waveform::Square
            } else {
                Waveform::Triangle
            },
            freq_hz: r.range(800.0, 1400.0),
            arp_semitones: [5.0, 7.0, 12.0][(r.next_u64() % 3) as usize],
            arp_time_s: r.range(0.04, 0.09),
            attack_s: 0.0,
            sustain_s: r.range(0.08, 0.15),
            punch: r.range(0.3, 0.6),
            decay_s: r.range(0.15, 0.35),
            ..d
        },
        "explosion" => SynthParams {
            wave: Waveform::Noise,
            freq_hz: r.range(60.0, 400.0),
            slide: r.range(-1.5, -0.2),
            attack_s: 0.0,
            sustain_s: r.range(0.1, 0.3),
            punch: r.range(0.4, 0.8),
            decay_s: r.range(0.4, 0.9),
            lowpass_hz: r.range(1500.0, 5000.0),
            resonance: r.range(0.0, 0.4),
            volume_db: -9.0,
            ..d
        },
        "laser" => SynthParams {
            wave: [Waveform::Square, Waveform::Saw, Waveform::Sine][(r.next_u64() % 3) as usize],
            freq_hz: r.range(900.0, 2200.0),
            freq_min_hz: r.range(80.0, 250.0),
            slide: r.range(-12.0, -5.0),
            slide_accel: r.range(0.0, 8.0),
            duty: r.range(0.1, 0.5),
            duty_sweep: r.range(-0.8, 0.8),
            attack_s: 0.0,
            sustain_s: r.range(0.05, 0.15),
            decay_s: r.range(0.05, 0.2),
            highpass_hz: r.range(0.0, 300.0),
            ..d
        },
        "hit" => SynthParams {
            wave: if r.next_f32() < 0.5 {
                Waveform::Noise
            } else {
                Waveform::Saw
            },
            freq_hz: r.range(150.0, 700.0),
            slide: r.range(-6.0, -2.0),
            attack_s: 0.0,
            sustain_s: r.range(0.01, 0.05),
            punch: 0.5,
            decay_s: r.range(0.05, 0.18),
            highpass_hz: r.range(80.0, 400.0),
            volume_db: -10.0,
            ..d
        },
        "powerup" => SynthParams {
            wave: if r.next_f32() < 0.5 {
                Waveform::Square
            } else {
                Waveform::Saw
            },
            freq_hz: r.range(200.0, 500.0),
            slide: r.range(1.0, 3.0),
            vibrato_semitones: r.range(0.0, 1.0),
            vibrato_hz: r.range(8.0, 16.0),
            retrigger_s: r.range(0.06, 0.12),
            attack_s: 0.0,
            sustain_s: r.range(0.2, 0.4),
            decay_s: r.range(0.1, 0.3),
            lowpass_hz: 7000.0,
            ..d
        },
        "blip" => SynthParams {
            wave: [Waveform::Square, Waveform::Sine, Waveform::Triangle]
                [(r.next_u64() % 3) as usize],
            freq_hz: r.range(500.0, 1500.0),
            duty: r.range(0.25, 0.5),
            attack_s: 0.0,
            sustain_s: r.range(0.02, 0.06),
            decay_s: r.range(0.01, 0.05),
            ..d
        },
        "footstep" => SynthParams {
            wave: Waveform::Noise,
            freq_hz: r.range(800.0, 2500.0),
            slide: r.range(-3.0, -1.0),
            attack_s: 0.002,
            sustain_s: r.range(0.01, 0.03),
            punch: 0.3,
            decay_s: r.range(0.04, 0.09),
            lowpass_hz: r.range(800.0, 2000.0),
            highpass_hz: 60.0,
            noise_mix: 0.0,
            volume_db: -4.0,
            ..d
        },
        other => {
            return Err(AudioError::Invalid(format!(
                "unknown preset '{other}' (available: {})",
                PRESETS.join(", ")
            )))
        }
    };
    Ok(p)
}

/// Total length in seconds of one rendered sound.
pub fn duration_s(p: &SynthParams) -> f32 {
    (p.attack_s + p.sustain_s + p.decay_s).max(0.001)
}

/// Sanity-check parameters before rendering.
pub fn validate(p: &SynthParams) -> Result<()> {
    let bad = |m: &str| Err(AudioError::Invalid(m.to_string()));
    if !(1.0..=20_000.0).contains(&p.freq_hz) {
        return bad("freq_hz must be within 1..20000");
    }
    if p.attack_s < 0.0 || p.sustain_s < 0.0 || p.decay_s < 0.0 {
        return bad("envelope times must be >= 0");
    }
    if duration_s(p) > 30.0 {
        return bad("total envelope longer than 30 s");
    }
    if !(0.0..=1.0).contains(&p.resonance) || !(0.0..=1.0).contains(&p.noise_mix) {
        return bad("resonance and noise_mix must be within 0..1");
    }
    if p.crush_bits > 24 {
        return bad("crush_bits must be 0..24");
    }
    Ok(())
}

/// Render the sound into `out` (cleared and resized), mono at `sample_rate`.
pub fn render_into(p: &SynthParams, sample_rate: u32, seed: u64, out: &mut Vec<f32>) {
    let sr = sample_rate as f32;
    let n = (duration_s(p) * sr).ceil() as usize;
    out.clear();
    out.resize(n, 0.0);
    let mut rng = Rng::new(seed);
    let gain = 10f32.powf(p.volume_db / 20.0);
    let (mut phase, mut noise_val) = (0.0f32, rng.bipolar());
    // State-variable filter state and one-pole high-pass state.
    let (mut lp, mut bp) = (0.0f32, 0.0f32);
    let (mut hp_prev_in, mut hp_prev_out) = (0.0f32, 0.0f32);
    let hp_coef = if p.highpass_hz > 0.0 {
        1.0 / (1.0 + 2.0 * PI * p.highpass_hz / sr)
    } else {
        1.0
    };
    let crush_levels = if p.crush_bits > 0 {
        (1u32 << (p.crush_bits - 1)) as f32
    } else {
        0.0
    };
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f32 / sr;
        let tm = if p.retrigger_s > 0.0 {
            t % p.retrigger_s
        } else {
            t
        };
        // Pitch in octaves relative to the base frequency.
        let mut oct = p.slide * tm + 0.5 * p.slide_accel * tm * tm;
        if p.arp_time_s > 0.0 && tm >= p.arp_time_s {
            oct += p.arp_semitones / 12.0;
        }
        oct += p.vibrato_semitones / 12.0 * (2.0 * PI * p.vibrato_hz * t).sin();
        let freq = (p.freq_hz * oct.exp2()).min(sr * 0.45);
        if p.slide < 0.0 && freq < p.freq_min_hz {
            break; // remaining samples stay silent
        }
        let prev_phase = phase;
        phase = (phase + freq / sr).fract();
        let duty = (p.duty + p.duty_sweep * tm).clamp(0.02, 0.98);
        // Noise is sample-and-hold, refreshed 16 times per cycle so pitch shapes its colour.
        if (phase * 16.0).floor() != (prev_phase * 16.0).floor() {
            noise_val = rng.bipolar();
        }
        let mut s = match p.wave {
            Waveform::Square => {
                if phase < duty {
                    0.6
                } else {
                    -0.6
                }
            }
            Waveform::Saw => 1.0 - 2.0 * phase,
            Waveform::Sine => (2.0 * PI * phase).sin(),
            Waveform::Triangle => 4.0 * (phase - 0.5).abs() - 1.0,
            Waveform::Noise => noise_val,
        };
        if p.noise_mix > 0.0 {
            s = s * (1.0 - p.noise_mix) + rng.bipolar() * p.noise_mix;
        }
        if p.lowpass_hz > 0.0 {
            // Chamberlin SVF; f clamped for stability.
            let f = (2.0 * (PI * p.lowpass_hz.min(sr * 0.2) / sr).sin()).min(1.2);
            let q = 1.0 - p.resonance * 0.9;
            lp += f * bp;
            let hp = s - lp - q * bp;
            bp += f * hp;
            s = lp;
        }
        if p.highpass_hz > 0.0 {
            let y = hp_coef * (hp_prev_out + s - hp_prev_in);
            hp_prev_in = s;
            hp_prev_out = y;
            s = y;
        }
        if crush_levels > 0.0 {
            s = (s * crush_levels).round() / crush_levels;
        }
        *o = (s * envelope(p, t) * gain).clamp(-1.0, 1.0);
    }
}

/// Envelope level at time `t`.
pub fn envelope(p: &SynthParams, t: f32) -> f32 {
    if t < p.attack_s {
        return t / p.attack_s;
    }
    let t = t - p.attack_s;
    if t < p.sustain_s {
        return 1.0 + p.punch * (1.0 - t / p.sustain_s.max(1e-6));
    }
    let t = t - p.sustain_s;
    if t < p.decay_s {
        return 1.0 - t / p.decay_s;
    }
    0.0
}

/// Place `one_shot` every `interval_s` seconds, `count` times, mixing overlaps.
pub fn sequence(one_shot: &[f32], sample_rate: u32, count: usize, interval_s: f32) -> Vec<f32> {
    let step = (interval_s * sample_rate as f32).round().max(1.0) as usize;
    let len = step * count.saturating_sub(1) + one_shot.len();
    let mut out = vec![0.0f32; len];
    for k in 0..count {
        for (o, s) in out[k * step..].iter_mut().zip(one_shot) {
            *o = (*o + s).clamp(-1.0, 1.0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_deterministic_and_seed_dependent() {
        for name in PRESETS {
            let a = preset(name, 7).unwrap();
            assert_eq!(a, preset(name, 7).unwrap());
            validate(&a).unwrap();
        }
        assert_ne!(preset("jump", 1).unwrap(), preset("jump", 2).unwrap());
        assert!(preset("nope", 0).is_err());
    }

    #[test]
    fn render_length_level_and_determinism() {
        let p = preset("coin", 3).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        render_into(&p, 44100, 3, &mut a);
        render_into(&p, 44100, 3, &mut b);
        assert_eq!(a, b);
        assert_eq!(a.len(), (duration_s(&p) * 44100.0).ceil() as usize);
        let peak = a.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= 1.0);
        assert!(a.last().unwrap().abs() < 0.01, "envelope should end near 0");
    }

    #[test]
    fn sequence_places_hits() {
        let one = vec![0.5f32; 10];
        let seq = sequence(&one, 100, 3, 0.5);
        assert_eq!(seq.len(), 110);
        assert_eq!(seq[50], 0.5);
        assert_eq!(seq[20], 0.0);
    }
}
