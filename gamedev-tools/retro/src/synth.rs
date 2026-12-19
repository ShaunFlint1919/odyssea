//! Shared chip-style voice synthesis used by `retro-tracker` and
//! `retro-sfx-table`: band-limited-free (deliberately "raw") pulse waves with
//! four duty settings, a 32-step quantised triangle, an 8-step saw and a
//! 15-bit linear-feedback noise generator, each with a 4-bit volume.

use serde::{Deserialize, Serialize};

/// Waveform of a chip voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wave {
    Pulse,
    Triangle,
    Noise,
    Saw,
}

impl Wave {
    pub fn parse(s: &str) -> Option<Wave> {
        match s.to_ascii_lowercase().as_str() {
            "pulse" | "square" | "p" => Some(Wave::Pulse),
            "triangle" | "tri" | "t" => Some(Wave::Triangle),
            "noise" | "n" => Some(Wave::Noise),
            "saw" | "s" => Some(Wave::Saw),
            _ => None,
        }
    }
}

/// Duty cycles selectable with a 2-bit field.
pub const DUTIES: [f32; 4] = [0.125, 0.25, 0.5, 0.75];

/// Frequency of a MIDI-style note number (69 = 440 Hz).
pub fn note_freq(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

/// One oscillator with persistent phase and noise state.
#[derive(Debug, Clone)]
pub struct Voice {
    pub wave: Wave,
    phase: f32,
    lfsr: u16,
    noise_out: f32,
    /// Short-period noise mode (feedback from bit 6 instead of bit 1).
    pub short_noise: bool,
}

impl Voice {
    pub fn new(wave: Wave, seed: u64) -> Self {
        let mut lfsr = (seed as u16) & 0x7FFF;
        if lfsr == 0 {
            lfsr = 1;
        }
        Voice {
            wave,
            phase: 0.0,
            lfsr,
            noise_out: 1.0,
            short_noise: false,
        }
    }

    fn clock_noise(&mut self) {
        let tap = if self.short_noise { 6 } else { 1 };
        let bit = (self.lfsr ^ (self.lfsr >> tap)) & 1;
        self.lfsr = (self.lfsr >> 1) | (bit << 14);
        self.noise_out = if self.lfsr & 1 == 0 { 1.0 } else { -1.0 };
    }

    /// Render `n` samples at frequency `freq` and 4-bit volume `vol`,
    /// adding them (scaled by `gain`) into `out`.
    pub fn render(&mut self, freq: f32, vol: u8, duty: u8, rate: f32, gain: f32, out: &mut [f32]) {
        let amp = (vol.min(15) as f32 / 15.0) * gain;
        // Noise is clocked faster than the pitch so it covers the audio band.
        let step = match self.wave {
            Wave::Noise => (freq * 8.0) / rate,
            _ => freq / rate,
        };
        for s in out.iter_mut() {
            let v = match self.wave {
                Wave::Pulse => {
                    if self.phase < DUTIES[(duty & 3) as usize] {
                        1.0
                    } else {
                        -1.0
                    }
                }
                Wave::Triangle => {
                    // 32-step quantised triangle (always full volume on real
                    // chips; we still honour vol so tables can fade it).
                    let t = (self.phase * 32.0).floor() as i32;
                    let level = if t < 16 { t } else { 31 - t };
                    level as f32 / 7.5 - 1.0
                }
                Wave::Saw => ((self.phase * 8.0).floor() / 3.5) - 1.0,
                Wave::Noise => self.noise_out,
            };
            *s += v * amp;
            self.phase += step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                if self.wave == Wave::Noise {
                    self.clock_noise();
                }
            }
        }
    }
}

/// Soft-clip a mixed buffer into -1..1 and report the pre-clip peak.
pub fn soft_clip(buf: &mut [f32]) -> f32 {
    let mut peak = 0f32;
    for s in buf.iter_mut() {
        peak = peak.max(s.abs());
        *s = s.tanh();
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_is_440() {
        assert!((note_freq(69.0) - 440.0).abs() < 1e-3);
        assert!((note_freq(81.0) - 880.0).abs() < 1e-2);
    }

    #[test]
    fn pulse_duty_controls_high_fraction() {
        let mut v = Voice::new(Wave::Pulse, 1);
        let mut buf = vec![0.0; 8000];
        v.render(100.0, 15, 1, 8000.0, 1.0, &mut buf);
        let high = buf.iter().filter(|s| **s > 0.0).count() as f32 / buf.len() as f32;
        assert!((high - 0.25).abs() < 0.02, "high fraction {high}");
    }

    #[test]
    fn noise_is_deterministic_per_seed() {
        let mut a = Voice::new(Wave::Noise, 99);
        let mut b = Voice::new(Wave::Noise, 99);
        let mut x = vec![0.0; 512];
        let mut y = vec![0.0; 512];
        a.render(400.0, 10, 0, 22050.0, 1.0, &mut x);
        b.render(400.0, 10, 0, 22050.0, 1.0, &mut y);
        assert_eq!(x, y);
    }
}
