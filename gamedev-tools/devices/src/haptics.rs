//! Haptic pattern rendering (amplitude / frequency envelopes → waveform),
//! per-platform validation and an accessibility "reduce haptics" transform.

use crate::error::{invalid, Result};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Length of a rendered transient click in milliseconds.
pub const TRANSIENT_MS: f64 = 15.0;
/// Envelope level above which the actuator counts as active.
pub const ACTIVE_LEVEL: f64 = 0.05;

fn default_rate() -> u32 {
    2000
}

/// A haptic pattern.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pattern {
    pub name: String,
    #[serde(default = "default_rate")]
    pub sample_rate: u32,
    #[serde(default, rename = "event")]
    pub events: Vec<Event>,
}

/// Event kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Continuous,
    Transient,
}

/// One haptic event. Envelope points are `[time_ms_relative, value]`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub kind: Kind,
    pub start_ms: f64,
    #[serde(default)]
    pub duration_ms: f64,
    #[serde(default)]
    pub amplitude: Vec<[f64; 2]>,
    #[serde(default)]
    pub frequency: Vec<[f64; 2]>,
    #[serde(default)]
    pub intensity: f64,
    #[serde(default)]
    pub sharpness: f64,
}

impl Event {
    pub fn duration(&self) -> f64 {
        match self.kind {
            Kind::Continuous => self.duration_ms,
            Kind::Transient => TRANSIENT_MS,
        }
    }
    pub fn end_ms(&self) -> f64 {
        self.start_ms + self.duration()
    }
    pub fn peak_amplitude(&self) -> f64 {
        match self.kind {
            Kind::Continuous => self.amplitude.iter().map(|p| p[1]).fold(0.0, f64::max),
            Kind::Transient => self.intensity,
        }
    }
    /// Transient carrier frequency from sharpness.
    pub fn transient_hz(&self) -> f64 {
        80.0 + self.sharpness.clamp(0.0, 1.0) * 220.0
    }
}

impl Pattern {
    /// Structural validation.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate < 200 {
            return invalid("sample_rate must be >= 200 Hz");
        }
        for (i, e) in self.events.iter().enumerate() {
            if e.start_ms < 0.0 {
                return invalid(format!("event {i}: negative start"));
            }
            if e.kind == Kind::Continuous {
                if e.duration_ms <= 0.0 || e.amplitude.is_empty() {
                    return invalid(format!(
                        "event {i}: continuous needs duration_ms > 0 and amplitude points"
                    ));
                }
                for env in [&e.amplitude, &e.frequency] {
                    if env.windows(2).any(|w| w[1][0] < w[0][0]) {
                        return invalid(format!("event {i}: envelope times must be sorted"));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn duration_ms(&self) -> f64 {
        self.events.iter().map(Event::end_ms).fold(0.0, f64::max)
    }
}

/// Piecewise-linear envelope lookup with a monotonic cursor (allocation-free).
pub fn envelope_at(points: &[[f64; 2]], t: f64, cursor: &mut usize, default: f64) -> f64 {
    if points.is_empty() {
        return default;
    }
    while *cursor + 1 < points.len() && points[*cursor + 1][0] <= t {
        *cursor += 1;
    }
    let a = points[*cursor];
    if t <= a[0] || *cursor + 1 >= points.len() {
        return a[1];
    }
    let b = points[*cursor + 1];
    let u = (t - a[0]) / (b[0] - a[0]).max(1e-12);
    a[1] + (b[1] - a[1]) * u
}

/// Rendered waveform and summed amplitude envelope.
#[derive(Clone, Debug)]
pub struct Rendered {
    pub sample_rate: u32,
    pub wave: Vec<f64>,
    pub envelope: Vec<f64>,
    pub clipped: usize,
}

/// Render a pattern to samples (one allocation up front, none per sample).
pub fn render(p: &Pattern) -> Rendered {
    let sr = p.sample_rate as f64;
    let len = (p.duration_ms() / 1000.0 * sr).ceil() as usize + 1;
    let mut wave = vec![0.0; len];
    let mut envelope = vec![0.0; len];
    for e in &p.events {
        let i0 = (e.start_ms / 1000.0 * sr).round() as usize;
        let n = (e.duration() / 1000.0 * sr).round() as usize;
        let (mut ca, mut cf, mut phase) = (0usize, 0usize, 0.0f64);
        for k in 0..n.min(len.saturating_sub(i0)) {
            let t = k as f64 * 1000.0 / sr;
            let (amp, hz) = match e.kind {
                Kind::Continuous => (
                    envelope_at(&e.amplitude, t, &mut ca, 0.0),
                    envelope_at(&e.frequency, t, &mut cf, 160.0),
                ),
                Kind::Transient => (e.intensity * (-t / 4.0).exp(), e.transient_hz()),
            };
            phase = (phase + TAU * hz / sr) % TAU;
            wave[i0 + k] += amp * phase.sin();
            envelope[i0 + k] += amp;
        }
    }
    let mut clipped = 0;
    for w in wave.iter_mut() {
        if w.abs() > 1.0 {
            clipped += 1;
            *w = w.clamp(-1.0, 1.0);
        }
    }
    Rendered {
        sample_rate: p.sample_rate,
        wave,
        envelope,
        clipped,
    }
}

/// Waveform statistics.
#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub duration_ms: f64,
    pub events: usize,
    pub peak: f64,
    pub rms: f64,
    pub energy: f64,
    pub duty: f64,
    pub clipped_samples: usize,
}

pub fn stats(p: &Pattern, r: &Rendered) -> Stats {
    let n = r.wave.len().max(1) as f64;
    let sq: f64 = r.wave.iter().map(|w| w * w).sum();
    Stats {
        duration_ms: p.duration_ms(),
        events: p.events.len(),
        peak: r.envelope.iter().copied().fold(0.0, f64::max),
        rms: (sq / n).sqrt(),
        energy: sq / r.sample_rate as f64,
        duty: r.envelope.iter().filter(|&&e| e > ACTIVE_LEVEL).count() as f64 / n,
        clipped_samples: r.clipped,
    }
}

/// Platform actuator / policy limits.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Platform {
    pub name: String,
    pub max_total_ms: f64,
    pub max_event_ms: f64,
    pub max_amplitude: f64,
    pub min_freq_hz: f64,
    pub max_freq_hz: f64,
    pub max_events_per_sec: usize,
    pub min_transient_gap_ms: f64,
    pub max_duty_1s: f64,
}

/// Platform database file.
#[derive(Clone, Debug, Deserialize)]
pub struct Platforms {
    #[serde(rename = "platform")]
    pub list: Vec<Platform>,
}

/// A limit violation.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Violation {
    pub rule: String,
    pub at_ms: f64,
    pub detail: String,
}

/// Validate a rendered pattern against a platform.
pub fn check(p: &Pattern, r: &Rendered, plat: &Platform) -> Vec<Violation> {
    let mut v = Vec::new();
    let mut push = |rule: &str, at: f64, detail: String| {
        v.push(Violation {
            rule: rule.into(),
            at_ms: at,
            detail,
        })
    };
    let total = p.duration_ms();
    if total > plat.max_total_ms {
        push(
            "total-duration",
            0.0,
            format!("{total:.0} ms > {:.0} ms", plat.max_total_ms),
        );
    }
    for e in &p.events {
        if e.kind == Kind::Continuous && e.duration_ms > plat.max_event_ms {
            push(
                "event-duration",
                e.start_ms,
                format!("{:.0} ms > {:.0} ms", e.duration_ms, plat.max_event_ms),
            );
        }
        if e.peak_amplitude() > plat.max_amplitude + 1e-9 {
            push(
                "amplitude",
                e.start_ms,
                format!("{:.2} > {:.2}", e.peak_amplitude(), plat.max_amplitude),
            );
        }
        let freqs: Vec<f64> = match e.kind {
            Kind::Continuous if e.frequency.is_empty() => vec![160.0],
            Kind::Continuous => e.frequency.iter().map(|f| f[1]).collect(),
            Kind::Transient => vec![e.transient_hz()],
        };
        if let Some(f) = freqs
            .iter()
            .find(|&&f| f < plat.min_freq_hz || f > plat.max_freq_hz)
        {
            push(
                "frequency",
                e.start_ms,
                format!(
                    "{f:.0} Hz outside {:.0}-{:.0} Hz",
                    plat.min_freq_hz, plat.max_freq_hz
                ),
            );
        }
    }
    let mut starts: Vec<f64> = p.events.iter().map(|e| e.start_ms).collect();
    starts.sort_by(|a, b| a.total_cmp(b));
    let mut j = 0;
    let mut worst = (0usize, 0.0);
    for i in 0..starts.len() {
        while starts[i] - starts[j] >= 1000.0 {
            j += 1;
        }
        if i + 1 - j > worst.0 {
            worst = (i + 1 - j, starts[j]);
        }
    }
    if worst.0 > plat.max_events_per_sec {
        push(
            "event-rate",
            worst.1,
            format!(
                "{} events within 1 s > {}",
                worst.0, plat.max_events_per_sec
            ),
        );
    }
    let mut tr: Vec<f64> = p
        .events
        .iter()
        .filter(|e| e.kind == Kind::Transient)
        .map(|e| e.start_ms)
        .collect();
    tr.sort_by(|a, b| a.total_cmp(b));
    for w in tr.windows(2) {
        if w[1] - w[0] < plat.min_transient_gap_ms {
            push(
                "transient-gap",
                w[1],
                format!(
                    "{:.0} ms gap < {:.0} ms",
                    w[1] - w[0],
                    plat.min_transient_gap_ms
                ),
            );
        }
    }
    let win = r.sample_rate as usize;
    if !r.envelope.is_empty() {
        let w = win.min(r.envelope.len());
        let mut active = r.envelope[..w]
            .iter()
            .filter(|&&e| e > ACTIVE_LEVEL)
            .count();
        let mut best = (active, 0usize);
        for i in w..r.envelope.len() {
            active += usize::from(r.envelope[i] > ACTIVE_LEVEL);
            active -= usize::from(r.envelope[i - w] > ACTIVE_LEVEL);
            if active > best.0 {
                best = (active, i + 1 - w);
            }
        }
        let duty = best.0 as f64 / win as f64;
        if duty > plat.max_duty_1s {
            let at = best.1 as f64 * 1000.0 / r.sample_rate as f64;
            push(
                "duty-cycle",
                at,
                format!(
                    "{:.0}% active in 1 s > {:.0}%",
                    duty * 100.0,
                    plat.max_duty_1s * 100.0
                ),
            );
        }
    }
    if r.clipped > 0 {
        push(
            "clipping",
            0.0,
            format!("{} samples clipped by overlapping events", r.clipped),
        );
    }
    v
}

/// Accessibility "reduce haptics" variant: scale intensity, cap durations and
/// thin out transient bursts.
pub fn reduce(p: &Pattern, factor: f64, max_event_ms: f64, min_gap_ms: f64) -> Pattern {
    let mut out = p.clone();
    out.name = format!("{}-reduced", p.name);
    out.events.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
    let mut last_transient = f64::NEG_INFINITY;
    out.events.retain(|e| {
        if e.kind == Kind::Transient {
            if e.start_ms - last_transient < min_gap_ms {
                return false;
            }
            last_transient = e.start_ms;
        }
        true
    });
    for e in &mut out.events {
        e.intensity *= factor;
        if e.kind == Kind::Continuous && e.duration_ms > max_event_ms {
            let mut c = 0;
            let tail = envelope_at(&e.amplitude, max_event_ms, &mut c, 0.0);
            e.amplitude.retain(|pt| pt[0] < max_event_ms);
            e.amplitude.push([max_event_ms, tail]);
            e.frequency.retain(|pt| pt[0] <= max_event_ms);
            e.duration_ms = max_event_ms;
        }
        for a in &mut e.amplitude {
            a[1] *= factor;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pat(events: Vec<Event>) -> Pattern {
        Pattern {
            name: "t".into(),
            sample_rate: 2000,
            events,
        }
    }

    fn cont(start: f64, dur: f64, amp: f64) -> Event {
        Event {
            kind: Kind::Continuous,
            start_ms: start,
            duration_ms: dur,
            amplitude: vec![[0.0, amp], [dur, amp]],
            frequency: vec![[0.0, 150.0]],
            intensity: 0.0,
            sharpness: 0.0,
        }
    }

    fn click(start: f64) -> Event {
        Event {
            kind: Kind::Transient,
            start_ms: start,
            duration_ms: 0.0,
            amplitude: vec![],
            frequency: vec![],
            intensity: 1.0,
            sharpness: 0.5,
        }
    }

    #[test]
    fn envelope_interpolates() {
        let pts = [[0.0, 0.0], [10.0, 1.0], [20.0, 0.0]];
        let mut c = 0;
        assert!((envelope_at(&pts, 5.0, &mut c, 0.0) - 0.5).abs() < 1e-12);
        assert!((envelope_at(&pts, 15.0, &mut c, 0.0) - 0.5).abs() < 1e-12);
        assert_eq!(envelope_at(&pts, 30.0, &mut c, 0.0), 0.0);
    }

    #[test]
    fn renders_expected_length_and_peak() {
        let p = pat(vec![cont(0.0, 100.0, 0.8)]);
        let r = render(&p);
        assert_eq!(r.wave.len(), 201);
        let s = stats(&p, &r);
        assert!((s.peak - 0.8).abs() < 1e-9);
        assert!(s.rms > 0.5 && s.rms < 0.6);
        assert_eq!(r.clipped, 0);
    }

    #[test]
    fn reduce_fixes_gap_and_duty_violations() {
        let plat = Platform {
            name: "p".into(),
            max_total_ms: 5000.0,
            max_event_ms: 1000.0,
            max_amplitude: 1.0,
            min_freq_hz: 60.0,
            max_freq_hz: 300.0,
            max_events_per_sec: 20,
            min_transient_gap_ms: 30.0,
            max_duty_1s: 0.5,
        };
        let mut evs = vec![cont(0.0, 900.0, 1.0)];
        evs.extend((0..10).map(|i| click(1000.0 + i as f64 * 20.0)));
        let p = pat(evs);
        let v = check(&p, &render(&p), &plat);
        assert!(v.iter().any(|v| v.rule == "transient-gap"));
        assert!(v.iter().any(|v| v.rule == "duty-cycle"));
        let r = reduce(&p, 0.5, 300.0, 60.0);
        assert!(check(&r, &render(&r), &plat).is_empty());
        assert!(r.events.len() < p.events.len());
    }
}
