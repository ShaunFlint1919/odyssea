//! Rhythm-game chart validator and difficulty rater.
//!
//! A chart has a BPM, an offset, a lane count, allowed beat subdivisions and
//! a list of notes `[time_ms, lane]` or holds `[time_ms, lane, length_ms]`.
//! The validator snaps every note to the beat grid, finds physically
//! impossible patterns (overlaps, jacks faster than a finger can repeat,
//! chords that need more fingers than a hand has, notes inside a held lane),
//! and rates difficulty from peak density, stamina windows, jacks and chords.

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Chart {
    pub title: String,
    pub bpm: f64,
    #[serde(default)]
    pub offset_ms: f64,
    pub lanes: u32,
    /// Allowed subdivisions per beat, e.g. [1, 2, 4] for quarters to 16ths.
    #[serde(default = "subs")]
    pub subdivisions: Vec<u32>,
    /// Designer-declared difficulty (1-10) to compare with the rating.
    #[serde(default)]
    pub declared_difficulty: Option<f64>,
    pub notes: Vec<Vec<f64>>,
}

fn subs() -> Vec<u32> {
    vec![1, 2, 3, 4]
}

#[derive(Debug, Clone, Copy)]
pub struct Note {
    pub t: f64,
    pub lane: u32,
    pub len: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub grid_tolerance_ms: f64,
    pub min_jack_ms: f64,
    pub fingers_per_hand: u32,
    pub rating_tolerance: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            grid_tolerance_ms: 3.0,
            min_jack_ms: 70.0,
            fingers_per_hand: 2,
            rating_tolerance: 1.5,
        }
    }
}

impl Chart {
    pub fn notes(&self) -> Result<Vec<Note>> {
        if self.bpm <= 0.0 || self.lanes == 0 || self.lanes > 64 || self.subdivisions.contains(&0) {
            return Err(GaError::Invalid(
                "bpm > 0, lanes in 1..=64, subdivisions >= 1".into(),
            ));
        }
        let mut out = Vec::with_capacity(self.notes.len());
        for (i, n) in self.notes.iter().enumerate() {
            if n.len() < 2 || n.len() > 3 {
                return Err(GaError::Invalid(format!(
                    "note {i}: expected [time_ms, lane] or [time_ms, lane, len_ms]"
                )));
            }
            if n[1] < 0.0 || n[1] as u32 >= self.lanes || n[1].fract() != 0.0 {
                return Err(GaError::Invalid(format!(
                    "note {i}: lane {} out of range",
                    n[1]
                )));
            }
            out.push(Note {
                t: n[0],
                lane: n[1] as u32,
                len: n.get(2).copied().unwrap_or(0.0),
            });
        }
        out.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.lane.cmp(&b.lane)));
        Ok(out)
    }
}

/// Distance in ms from `t` to the nearest allowed grid line.
pub fn grid_error(t: f64, bpm: f64, offset: f64, subs: &[u32]) -> f64 {
    let beat_ms = 60_000.0 / bpm;
    let beats = (t - offset) / beat_ms;
    subs.iter()
        .map(|&s| {
            let step = 1.0 / s as f64;
            let snapped = (beats / step).round() * step;
            ((beats - snapped) * beat_ms).abs()
        })
        .fold(f64::INFINITY, f64::min)
}

/// Counts chords and reports hands needing more than `fingers_per_hand` fingers.
///
/// With finite times (`fast`) the notes before a chord that still count are a short
/// suffix (|dt| < 1 ms) plus holds that are still held, so they are found incrementally
/// instead of rescanning every earlier note (O(n^2)). Otherwise the original full scan
/// runs, so odd inputs (NaN / infinite times) behave exactly as before.
fn chord_check(
    notes: &[Note],
    half: u32,
    fingers_per_hand: u32,
    fast: bool,
    impossible: &mut Vec<String>,
) -> usize {
    let mut chords = 0;
    let mut held: Vec<usize> = Vec::new();
    let mut next_hold = 0usize;
    let mut i = 0;
    while i < notes.len() {
        let mut j = i;
        while j < notes.len() && (notes[j].t - notes[i].t).abs() < 1.0 {
            j += 1;
        }
        if j - i > 1 {
            chords += 1;
        }
        // Count active fingers per hand: chord notes plus holds still held.
        let t = notes[i].t;
        let mut hands = [0u32; 2];
        if fast {
            // Notes k < j with |t_k - t| < 1: a contiguous run ending at j (sorted times).
            let mut lo = i;
            while lo > 0 && (notes[lo - 1].t - t).abs() < 1.0 {
                lo -= 1;
            }
            for n in &notes[lo..j] {
                hands[(n.lane >= half) as usize] += 1;
            }
            // Earlier notes count only as holds still held (t_k < t holds for them).
            while next_hold < lo {
                if notes[next_hold].len > 0.0 {
                    held.push(next_hold);
                }
                next_hold += 1;
            }
            held.retain(|&k| {
                let n = &notes[k];
                if k >= lo {
                    // Already counted as part of the chord window; keep for later chords.
                    return true;
                }
                if t <= n.t + n.len {
                    hands[(n.lane >= half) as usize] += 1;
                    true
                } else {
                    false // expired for good: later chords are not earlier in time
                }
            });
        } else {
            for n in notes[..j]
                .iter()
                .filter(|n| (n.t - t).abs() < 1.0 || (n.len > 0.0 && n.t < t && t <= n.t + n.len))
            {
                hands[(n.lane >= half) as usize] += 1;
            }
        }
        for (h, &c) in hands.iter().enumerate() {
            if c > fingers_per_hand {
                impossible.push(format!(
                    "{t:.1}ms: {} hand needs {c} fingers",
                    if h == 0 { "left" } else { "right" }
                ));
            }
        }
        i = j;
    }
    chords
}

#[derive(Debug, Clone, Serialize)]
pub struct RhythmReport {
    pub title: String,
    pub notes: usize,
    pub length_s: f64,
    pub avg_nps: f64,
    pub peak_nps: f64,
    pub longest_stamina_s: f64,
    pub jacks: usize,
    pub chords: usize,
    pub rating: f64,
    pub off_grid: Vec<String>,
    pub impossible: Vec<String>,
    pub rating_mismatch: Option<String>,
}

pub fn analyze(chart: &Chart, lim: Limits) -> Result<RhythmReport> {
    let notes = chart.notes()?;
    let mut off_grid = Vec::new();
    let mut impossible = Vec::new();
    for n in &notes {
        let e = grid_error(n.t, chart.bpm, chart.offset_ms, &chart.subdivisions);
        if e > lim.grid_tolerance_ms {
            off_grid.push(format!("{:.1}ms lane {}: {:.1}ms off grid", n.t, n.lane, e));
        }
    }
    // Per-lane checks: duplicates, jacks too fast, notes inside holds.
    let mut last: Vec<Option<Note>> = vec![None; chart.lanes as usize];
    let mut jacks = 0;
    // A jack is a note on a lane that was also hit at the previous timestamp.
    let (mut cur_t, mut cur_mask, mut prev_mask) = (f64::NAN, 0u64, 0u64);
    for n in &notes {
        if (n.t - cur_t).abs() >= 1.0 || cur_t.is_nan() {
            prev_mask = cur_mask;
            cur_mask = 0;
            cur_t = n.t;
        }
        if prev_mask >> n.lane & 1 == 1 {
            jacks += 1;
        }
        cur_mask |= 1 << n.lane;
        if let Some(p) = last[n.lane as usize] {
            let gap = n.t - p.t;
            if gap.abs() < 1e-6 {
                impossible.push(format!("{:.1}ms lane {}: duplicate note", n.t, n.lane));
            } else if p.len > 0.0 && n.t <= p.t + p.len {
                impossible.push(format!("{:.1}ms lane {}: note during hold", n.t, n.lane));
            } else if gap < lim.min_jack_ms {
                impossible.push(format!(
                    "{:.1}ms lane {}: jack gap {:.1}ms < {}ms",
                    n.t, n.lane, gap, lim.min_jack_ms
                ));
            }
        }
        last[n.lane as usize] = Some(*n);
    }
    // Chords: notes sharing a timestamp; split lanes into left/right hands.
    let fast = notes.iter().all(|n| n.t.is_finite());
    let chords = chord_check(
        &notes,
        chart.lanes.div_ceil(2),
        lim.fingers_per_hand,
        fast,
        &mut impossible,
    );
    // Density over 1 s sliding windows (two-pointer, no allocation).
    let (first, last_t) = (
        notes.first().map_or(0.0, |n| n.t),
        notes.last().map_or(0.0, |n| n.t),
    );
    let length_s = ((last_t - first) / 1000.0).max(1e-3);
    let mut peak = 0usize;
    let mut lo = 0;
    for hi in 0..notes.len() {
        while notes[hi].t - notes[lo].t >= 1000.0 {
            lo += 1;
        }
        peak = peak.max(hi - lo + 1);
    }
    // Stamina: longest run of consecutive 1 s windows each above 60 % of peak.
    let threshold = (peak as f64 * 0.6).max(4.0);
    let (mut best, mut run) = (0.0f64, 0.0f64);
    let mut lo = 0;
    let mut hi = 0;
    let mut w = first;
    while w <= last_t {
        while hi < notes.len() && notes[hi].t < w + 1000.0 {
            hi += 1;
        }
        while lo < hi && notes[lo].t < w {
            lo += 1;
        }
        if (hi - lo) as f64 >= threshold {
            run += 0.5;
            best = best.max(run + 0.5);
        } else {
            run = 0.0;
        }
        w += 500.0;
    }
    let avg_nps = notes.len() as f64 / length_s;
    let jack_ratio = jacks as f64 / notes.len().max(1) as f64;
    let chord_ratio = chords as f64 / notes.len().max(1) as f64;
    let raw =
        0.45 * peak as f64 + 0.25 * avg_nps + 0.08 * best + 6.0 * jack_ratio + 2.0 * chord_ratio;
    let rating = (raw.max(0.0).sqrt() * 2.2).clamp(1.0, 10.0);
    let rating = (rating * 10.0).round() / 10.0;
    let rating_mismatch = chart.declared_difficulty.and_then(|d| {
        ((d - rating).abs() > lim.rating_tolerance)
            .then(|| format!("declared {d} but rated {rating}"))
    });
    Ok(RhythmReport {
        title: chart.title.clone(),
        notes: notes.len(),
        length_s,
        avg_nps,
        peak_nps: peak as f64,
        longest_stamina_s: best,
        jacks,
        chords,
        rating,
        off_grid,
        impossible,
        rating_mismatch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(notes: Vec<Vec<f64>>) -> Chart {
        Chart {
            title: "t".into(),
            bpm: 120.0,
            offset_ms: 0.0,
            lanes: 4,
            subdivisions: vec![1, 2, 4],
            declared_difficulty: None,
            notes,
        }
    }

    #[test]
    fn incremental_chord_check_matches_full_scan() {
        let mut seed = 17u64;
        let mut rnd = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..50 {
            let mut notes = Vec::new();
            let mut t = 0.0;
            for _ in 0..300 {
                t += [0.0, 0.4, 0.9, 1.0, 1.5, 50.0, 120.0][rnd(7) as usize];
                let len = [0.0, 0.0, 0.0, 30.0, 200.0, -5.0][rnd(6) as usize];
                notes.push(Note {
                    t,
                    lane: rnd(6) as u32,
                    len,
                });
            }
            notes.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.lane.cmp(&b.lane)));
            for fingers in [1, 2, 3] {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                let ca = chord_check(&notes, 3, fingers, true, &mut a);
                let cb = chord_check(&notes, 3, fingers, false, &mut b);
                assert_eq!((ca, a), (cb, b));
            }
        }
    }

    #[test]
    fn grid_snapping() {
        assert!(grid_error(500.0, 120.0, 0.0, &[1]) < 1e-9);
        assert!(grid_error(625.0, 120.0, 0.0, &[4]) < 1e-9);
        assert!((grid_error(600.0, 120.0, 0.0, &[2]) - 100.0).abs() < 1e-9);
        let r = analyze(
            &chart(vec![vec![0.0, 0.0], vec![510.0, 1.0]]),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(r.off_grid.len(), 1);
    }

    #[test]
    fn impossible_patterns() {
        let c = chart(vec![
            vec![0.0, 0.0],
            vec![0.0, 1.0],
            vec![0.0, 2.0],
            vec![0.0, 3.0],
            vec![500.0, 0.0, 1000.0],
            vec![1000.0, 0.0],
            vec![2000.0, 0.0],
            vec![2000.0, 1.0],
            vec![2000.0, 1.0],
        ]);
        let r = analyze(
            &c,
            Limits {
                fingers_per_hand: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(r.impossible.iter().any(|s| s.contains("fingers")));
        assert!(r.impossible.iter().any(|s| s.contains("during hold")));
        assert!(r.impossible.iter().any(|s| s.contains("duplicate")));
    }

    #[test]
    fn denser_charts_rate_higher() {
        let easy = chart(
            (0..16)
                .map(|i| vec![i as f64 * 500.0, (i % 4) as f64])
                .collect(),
        );
        let hard = chart(
            (0..128)
                .map(|i| vec![i as f64 * 125.0, (i % 4) as f64])
                .collect(),
        );
        let (e, h) = (
            analyze(&easy, Limits::default()).unwrap(),
            analyze(&hard, Limits::default()).unwrap(),
        );
        assert!(h.rating > e.rating + 1.0, "{} vs {}", h.rating, e.rating);
        assert_eq!(h.peak_nps, 8.0);
    }

    #[test]
    fn jacks_count_repeated_lanes() {
        let c = chart(vec![
            vec![0.0, 0.0],
            vec![250.0, 0.0],
            vec![500.0, 1.0],
            vec![750.0, 2.0],
            vec![1000.0, 2.0],
        ]);
        assert_eq!(analyze(&c, Limits::default()).unwrap().jacks, 2);
    }
}
