//! Seamless loop-point search.
//!
//! Candidate loop boundaries are restricted to rising zero crossings of the mono
//! mix; every (start, end) pair whose length is within bounds is scored by the
//! normalised cross-correlation of the audio around the two boundaries (what is
//! heard right before/after the jump versus what the original material does),
//! multiplied by an RMS match factor. The best pairs are returned.

use crate::common::{AudioError, Result};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct LoopSearch {
    /// Minimum and maximum loop length in frames.
    pub min_len: usize,
    pub max_len: usize,
    /// Half-window compared around each boundary, in frames.
    pub window: usize,
    /// Upper bound on zero-crossing candidates (evenly thinned beyond this).
    pub max_candidates: usize,
    /// Number of best results to keep.
    pub top: usize,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct LoopCandidate {
    /// First frame of the loop.
    pub start: usize,
    /// Frame where playback jumps back to `start` (exclusive end).
    pub end: usize,
    pub score: f32,
    pub correlation: f32,
    pub rms_match: f32,
}

/// Rising zero crossings (`x[i-1] < 0 <= x[i]`).
pub fn rising_zero_crossings(x: &[f32]) -> Vec<usize> {
    (1..x.len())
        .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .collect()
}

fn thin(mut v: Vec<usize>, max: usize) -> Vec<usize> {
    if v.len() <= max || max == 0 {
        return v;
    }
    let n = v.len();
    let picked: Vec<usize> = (0..max).map(|k| v[k * n / max]).collect();
    v.clear();
    v.extend(picked);
    v
}

/// Accumulate dot / energies of two equally long slices.
fn accumulate(a: &[f32], b: &[f32], acc: &mut [f64; 3]) {
    for (x, y) in a.iter().zip(b) {
        acc[0] += (*x as f64) * (*y as f64);
        acc[1] += (*x as f64) * (*x as f64);
        acc[2] += (*y as f64) * (*y as f64);
    }
}

/// Score the jump `end -> start` in mono signal `x`.
pub fn score_pair(x: &[f32], start: usize, end: usize, window: usize) -> Option<LoopCandidate> {
    let mut acc = [0.0f64; 3];
    let mut used = 0;
    // Before the boundary: the loop tail should resemble what precedes the start.
    let pre = window.min(start);
    if pre > 0 {
        accumulate(&x[start - pre..start], &x[end - pre..end], &mut acc);
        used += pre;
    }
    // After the boundary: what follows the end originally vs. the loop head.
    let post = window.min(x.len() - end).min(end - start);
    if post > 0 {
        accumulate(&x[start..start + post], &x[end..end + post], &mut acc);
        used += post;
    }
    finish_pair(start, end, &acc, used)
}

/// Turn accumulated dot / energies into a candidate (shared by the scalar and batched paths).
fn finish_pair(start: usize, end: usize, acc: &[f64; 3], used: usize) -> Option<LoopCandidate> {
    if used == 0 {
        return None;
    }
    let corr = if acc[1] > 0.0 && acc[2] > 0.0 {
        (acc[0] / (acc[1] * acc[2]).sqrt()) as f32
    } else if acc[1] == 0.0 && acc[2] == 0.0 {
        1.0 // both silent: trivially seamless
    } else {
        0.0
    };
    let rms_match = if acc[1].max(acc[2]) > 0.0 {
        (acc[1].min(acc[2]) / acc[1].max(acc[2])).sqrt() as f32
    } else {
        1.0
    };
    Some(LoopCandidate {
        start,
        end,
        score: corr.max(0.0) * rms_match,
        correlation: corr,
        rms_match,
    })
}

/// Pairs scored together by [`score_batch`].
const BATCH: usize = 4;

/// Scores `BATCH` jumps sharing one `start` (and equal `pre` / `post` lengths) in a single
/// pass. Every accumulator is still a plain left-to-right sum over the same terms as
/// [`score_pair`] (so results are bit-identical), but the independent chains overlap
/// instead of waiting on each other's floating-point add latency. `xd` is `x` as f64.
fn score_batch(
    xd: &[f64],
    start: usize,
    ends: &[usize; BATCH],
    pre: usize,
    post: usize,
) -> [[f64; 3]; BATCH] {
    let mut ab = [0.0f64; BATCH];
    let mut bb = [0.0f64; BATCH];
    let mut aa = 0.0f64;
    let seg = |a0: usize,
               b0: [usize; BATCH],
               n: usize,
               aa: &mut f64,
               ab: &mut [f64; BATCH],
               bb: &mut [f64; BATCH]| {
        let a = &xd[a0..a0 + n];
        let bs: [&[f64]; BATCH] = std::array::from_fn(|j| &xd[b0[j]..b0[j] + n]);
        for k in 0..n {
            let x = a[k];
            for j in 0..BATCH {
                let y = bs[j][k];
                ab[j] += x * y;
                bb[j] += y * y;
            }
            *aa += x * x;
        }
    };
    if pre > 0 {
        seg(
            start - pre,
            ends.map(|e| e - pre),
            pre,
            &mut aa,
            &mut ab,
            &mut bb,
        );
    }
    if post > 0 {
        seg(start, *ends, post, &mut aa, &mut ab, &mut bb);
    }
    std::array::from_fn(|j| [ab[j], aa, bb[j]])
}

/// Find the best loops in a mono signal.
pub fn find_loops(x: &[f32], cfg: &LoopSearch) -> Result<Vec<LoopCandidate>> {
    if cfg.min_len == 0 || cfg.min_len > cfg.max_len {
        return Err(AudioError::Invalid("invalid loop length bounds".into()));
    }
    if x.len() <= cfg.min_len {
        return Err(AudioError::Invalid(format!(
            "audio ({} frames) shorter than the minimum loop length ({})",
            x.len(),
            cfg.min_len
        )));
    }
    let mut zc = rising_zero_crossings(x);
    zc.push(x.len()); // allow looping the whole tail
    let zc = thin(zc, cfg.max_candidates);
    let xd: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    let mut best: Vec<LoopCandidate> = Vec::with_capacity(cfg.top + 1);
    // Prefer longer loops on ties so the result is musically useful.
    let better = |a: &LoopCandidate, b: &LoopCandidate| {
        a.score > b.score + 1e-6
            || ((a.score - b.score).abs() <= 1e-6 && a.end - a.start > b.end - b.start)
    };
    let offer = |c: LoopCandidate, best: &mut Vec<LoopCandidate>| {
        if best.len() < cfg.top || better(&c, best.last().unwrap()) {
            let pos = best
                .iter()
                .position(|b| better(&c, b))
                .unwrap_or(best.len());
            best.insert(pos, c);
            best.truncate(cfg.top);
        }
    };
    let mut ends: Vec<usize> = Vec::new();
    for (i, &s) in zc.iter().enumerate() {
        // Ends in length range, in the same order as before.
        ends.clear();
        for &e in &zc[i + 1..] {
            let len = e - s;
            if len < cfg.min_len {
                continue;
            }
            if len > cfg.max_len {
                break;
            }
            ends.push(e);
        }
        let pre = cfg.window.min(s);
        let post_of = |e: usize| cfg.window.min(x.len() - e).min(e - s);
        let mut k = 0;
        while k < ends.len() {
            if k + BATCH <= ends.len() {
                let batch: [usize; BATCH] = std::array::from_fn(|j| ends[k + j]);
                let post = post_of(batch[0]);
                if pre + post > 0 && batch.iter().all(|&e| post_of(e) == post) {
                    let accs = score_batch(&xd, s, &batch, pre, post);
                    for j in 0..BATCH {
                        if let Some(c) = finish_pair(s, batch[j], &accs[j], pre + post) {
                            offer(c, &mut best);
                        }
                    }
                    k += BATCH;
                    continue;
                }
            }
            if let Some(c) = score_pair(x, s, ends[k], cfg.window) {
                offer(c, &mut best);
            }
            k += 1;
        }
    }
    Ok(best)
}

/// Crossfade the loop tail into the material before the loop start so the jump is
/// seamless. Works on interleaved audio; `fade` frames are clamped to `start`.
pub fn crossfade_loop(samples: &mut [f32], channels: usize, start: usize, end: usize, fade: usize) {
    let fade = fade.min(start).min(end - start);
    for k in 0..fade {
        let a = (k + 1) as f32 / fade as f32;
        // Equal-power fade.
        let (g_out, g_in) = (
            (a * std::f32::consts::FRAC_PI_2).cos(),
            (a * std::f32::consts::FRAC_PI_2).sin(),
        );
        for c in 0..channels {
            let dst = (end - fade + k) * channels + c;
            let src = (start - fade + k) * channels + c;
            samples[dst] = samples[dst] * g_out + samples[src] * g_in;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Rng;

    fn cfg(min: usize, max: usize) -> LoopSearch {
        LoopSearch {
            min_len: min,
            max_len: max,
            window: 256,
            max_candidates: 400,
            top: 3,
        }
    }

    #[test]
    fn batched_scores_match_scalar_scores() {
        let mut r = Rng::new(3);
        let x: Vec<f32> = (0..6_000)
            .map(|i| (i as f32 * 0.07).sin() * 0.4 + r.bipolar() * 0.05)
            .collect();
        let xd: Vec<f64> = x.iter().map(|&v| v as f64).collect();
        let (s, window) = (300usize, 64usize);
        let pre = window.min(s);
        let same = [700usize, 1500, 2600, 3333];
        let accs = score_batch(&xd, s, &same, pre, window);
        for (j, &e) in same.iter().enumerate() {
            let want = score_pair(&x, s, e, window).unwrap();
            let got = finish_pair(s, e, &accs[j], pre + window).unwrap();
            assert_eq!(want, got);
        }
        // Whole search equals a naive scalar search.
        let c = LoopSearch {
            min_len: 200,
            max_len: 6_000,
            window,
            max_candidates: 300,
            top: 5,
        };
        let got = find_loops(&x, &c).unwrap();
        let mut zc = rising_zero_crossings(&x);
        zc.push(x.len());
        let zc = thin(zc, c.max_candidates);
        let mut all = Vec::new();
        for (i, &a) in zc.iter().enumerate() {
            for &b in &zc[i + 1..] {
                if (c.min_len..=c.max_len).contains(&(b - a)) {
                    all.extend(score_pair(&x, a, b, window));
                }
            }
        }
        let top = all.iter().map(|p| p.score).fold(f32::MIN, f32::max);
        assert_eq!(got[0].score, top);
    }

    #[test]
    fn periodic_signal_loops_on_period_multiple() {
        let period = 100.0;
        let x: Vec<f32> = (0..20_000)
            .map(|i| (2.0 * std::f32::consts::PI * i as f32 / period).sin() * 0.5)
            .collect();
        let best = find_loops(&x, &cfg(5_000, 20_000)).unwrap();
        let b = best[0];
        assert!(b.score > 0.99, "score {}", b.score);
        let len = (b.end - b.start) as f32;
        assert!((len / period - (len / period).round()).abs() < 0.02);
    }

    #[test]
    fn noise_scores_low_and_bad_bounds_error() {
        let mut r = Rng::new(9);
        let x: Vec<f32> = (0..20_000).map(|_| r.bipolar()).collect();
        let best = find_loops(&x, &cfg(5_000, 15_000)).unwrap();
        assert!(best[0].score < 0.5, "noise score {}", best[0].score);
        assert!(find_loops(&x, &cfg(50_000, 60_000)).is_err());
    }

    #[test]
    fn crossfade_makes_tail_match_pre_start() {
        let mut s: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        crossfade_loop(&mut s, 1, 200, 800, 100);
        assert!((s[799] - 199.0).abs() < 1e-3);
        assert_eq!(s[650], 650.0);
    }
}
