//! Utility AI: response curves, consideration sets and exhaustive/sampled input sweeps
//! that find actions which are never chosen or always dominate.

use crate::common::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CurveKind {
    Linear,
    Quadratic,
    Logistic,
    Logit,
    Constant,
}

/// A response curve over a normalised input `x` in [0, 1]. Output is clamped to [0, 1].
///
/// * linear:    `m * (x - c) + b`
/// * quadratic: `m * (x - c)^k + b`
/// * logistic:  `k / (1 + e^(-m * (x - c))) + b`
/// * logit:     `k * ln(x' / (1 - x')) / m + b` with `x' = clamp(x - c)`
/// * constant:  `b`
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Curve {
    pub curve: CurveKind,
    #[serde(default = "one")]
    pub m: f64,
    #[serde(default = "one")]
    pub k: f64,
    #[serde(default)]
    pub b: f64,
    #[serde(default)]
    pub c: f64,
    #[serde(default)]
    pub invert: bool,
}

fn one() -> f64 {
    1.0
}

impl Curve {
    pub fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        let y = match self.curve {
            CurveKind::Linear => self.m * (x - self.c) + self.b,
            CurveKind::Quadratic => {
                let d = x - self.c;
                // Keep the sign for odd exponents on negative bases.
                self.m * d.signum() * d.abs().powf(self.k) + self.b
            }
            CurveKind::Logistic => self.k / (1.0 + (-self.m * (x - self.c)).exp()) + self.b,
            CurveKind::Logit => {
                let xp = (x - self.c).clamp(1e-6, 1.0 - 1e-6);
                let m = if self.m == 0.0 { 1.0 } else { self.m };
                self.k * (xp / (1.0 - xp)).ln() / m + self.b
            }
            CurveKind::Constant => self.b,
        };
        let y = if y.is_nan() { 0.0 } else { y.clamp(0.0, 1.0) };
        if self.invert {
            1.0 - y
        } else {
            y
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Consideration {
    pub input: String,
    #[serde(flatten)]
    pub curve: Curve,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Action {
    pub name: String,
    #[serde(default = "one")]
    pub weight: f64,
    #[serde(default)]
    pub considerations: Vec<Consideration>,
    /// Set for fallback actions that are allowed to never win.
    #[serde(default)]
    pub allow_never: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Input {
    #[serde(default)]
    pub min: f64,
    #[serde(default = "one")]
    pub max: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UtilitySet {
    pub inputs: BTreeMap<String, Input>,
    pub actions: Vec<Action>,
}

/// Compiled form: consideration inputs resolved to indices.
pub struct Compiled<'a> {
    pub set: &'a UtilitySet,
    pub input_names: Vec<&'a str>,
    refs: Vec<Vec<(usize, &'a Curve)>>,
}

impl UtilitySet {
    /// Structural problems (unknown inputs, empty ranges, bad weights).
    pub fn lint(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, i) in &self.inputs {
            if i.max <= i.min {
                out.push(format!("input {name:?}: max {} <= min {}", i.max, i.min));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for a in &self.actions {
            if !seen.insert(&a.name) {
                out.push(format!("duplicate action {:?}", a.name));
            }
            if a.weight <= 0.0 {
                out.push(format!("action {:?}: weight must be > 0", a.name));
            }
            for c in &a.considerations {
                if !self.inputs.contains_key(&c.input) {
                    out.push(format!("action {:?}: unknown input {:?}", a.name, c.input));
                }
            }
        }
        if self.actions.is_empty() {
            out.push("no actions".into());
        }
        out
    }

    pub fn compile(&self) -> Compiled<'_> {
        let input_names: Vec<&str> = self.inputs.keys().map(|s| s.as_str()).collect();
        let refs = self
            .actions
            .iter()
            .map(|a| {
                a.considerations
                    .iter()
                    .filter_map(|c| {
                        input_names
                            .iter()
                            .position(|n| *n == c.input)
                            .map(|i| (i, &c.curve))
                    })
                    .collect()
            })
            .collect();
        Compiled {
            set: self,
            input_names,
            refs,
        }
    }
}

impl Compiled<'_> {
    /// Scores every action for normalised inputs `x` into `out` (compensated product × weight).
    pub fn score_into(&self, x: &[f64], out: &mut [f64]) {
        for (ai, a) in self.set.actions.iter().enumerate() {
            let cons = &self.refs[ai];
            let mut s = 1.0;
            for &(i, c) in cons {
                s *= c.eval(x[i]);
            }
            if !cons.is_empty() {
                // Dave Mark's compensation factor so long consideration lists are not punished.
                let modf = 1.0 - 1.0 / cons.len() as f64;
                s += (1.0 - s) * modf * s;
            }
            out[ai] = s * a.weight;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionStats {
    pub name: String,
    pub wins: u64,
    pub win_rate: f64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
}

#[derive(Debug, Serialize)]
pub struct SweepReport {
    pub samples: u64,
    pub exhaustive: bool,
    pub near_ties: u64,
    pub actions: Vec<ActionStats>,
}

/// Sweeps the input space: exhaustive grid of `steps` per input when it fits in `max_samples`,
/// otherwise `max_samples` seeded random samples.
pub fn sweep(c: &Compiled, steps: usize, max_samples: u64, seed: u64, tie_eps: f64) -> SweepReport {
    let d = c.input_names.len();
    let na = c.set.actions.len();
    let steps = steps.max(2);
    let total = (steps as u64).checked_pow(d as u32).unwrap_or(u64::MAX);
    let exhaustive = total <= max_samples;
    let samples = if exhaustive { total } else { max_samples };
    let mut odo = vec![0usize; d];
    let mut x = vec![0.0; d];
    let mut scores = vec![0.0; na];
    let mut wins = vec![0u64; na];
    let mut mn = vec![f64::INFINITY; na];
    let mut mx = vec![f64::NEG_INFINITY; na];
    let mut sum = vec![0.0; na];
    let mut ties = 0;
    let mut rng = Rng::new(seed);
    // Exhaustive sweeps only ever evaluate a curve at `steps` distinct inputs, so tabulate
    // every consideration once (`table[slot * steps + step]`, same `eval` results) and
    // score by lookup. Slots follow action/consideration order, so the products are
    // formed in the same order as `score_into`.
    let mut table: Vec<f64> = Vec::new();
    let mut slot_input: Vec<usize> = Vec::new();
    let mut action_slots: Vec<(usize, usize)> = Vec::with_capacity(na);
    if exhaustive {
        for cons in &c.refs {
            let first = slot_input.len();
            for &(i, curve) in cons {
                slot_input.push(i);
                table.extend((0..steps).map(|st| curve.eval(st as f64 / (steps - 1) as f64)));
            }
            action_slots.push((first, slot_input.len()));
        }
    }
    let mut odo_now = vec![0usize; d];
    for _ in 0..samples {
        if exhaustive {
            odo_now.copy_from_slice(&odo);
            for slot in odo.iter_mut() {
                *slot += 1;
                if *slot < steps {
                    break;
                }
                *slot = 0;
            }
            for (ai, a) in c.set.actions.iter().enumerate() {
                let (lo, hi) = action_slots[ai];
                let mut s = 1.0;
                for k in lo..hi {
                    s *= table[k * steps + odo_now[slot_input[k]]];
                }
                if hi > lo {
                    let modf = 1.0 - 1.0 / (hi - lo) as f64;
                    s += (1.0 - s) * modf * s;
                }
                scores[ai] = s * a.weight;
            }
        } else {
            for v in x.iter_mut() {
                *v = rng.next_f64();
            }
            c.score_into(&x, &mut scores);
        }
        let (mut best, mut second) = (0usize, f64::NEG_INFINITY);
        for i in 0..na {
            let s = scores[i];
            mn[i] = mn[i].min(s);
            mx[i] = mx[i].max(s);
            sum[i] += s;
            if i > 0 && s > scores[best] {
                second = scores[best];
                best = i;
            } else if i > 0 && s > second {
                second = s;
            }
        }
        if na > 1 && scores[best] - second < tie_eps {
            ties += 1;
        }
        wins[best] += 1;
    }
    let actions = c
        .set
        .actions
        .iter()
        .enumerate()
        .map(|(i, a)| ActionStats {
            name: a.name.clone(),
            wins: wins[i],
            win_rate: wins[i] as f64 / samples.max(1) as f64,
            min: mn[i],
            max: mx[i],
            mean: sum[i] / samples.max(1) as f64,
        })
        .collect();
    SweepReport {
        samples,
        exhaustive,
        near_ties: ties,
        actions,
    }
}

/// One-line ASCII plot of a curve (8 levels).
pub fn sparkline(c: &Curve, width: usize) -> String {
    const LV: &[char] = &['_', '.', ',', '-', '~', '=', '*', '#'];
    (0..width)
        .map(|i| {
            let y = c.eval(i as f64 / (width - 1).max(1) as f64);
            LV[((y * (LV.len() - 1) as f64).round() as usize).min(LV.len() - 1)]
        })
        .collect()
}

/// Convert a raw input value into [0,1] using the input's range.
pub fn normalise(i: &Input, v: f64) -> f64 {
    ((v - i.min) / (i.max - i.min)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(kind: CurveKind, m: f64, k: f64, b: f64, c: f64) -> Curve {
        Curve {
            curve: kind,
            m,
            k,
            b,
            c,
            invert: false,
        }
    }

    #[test]
    fn curves_have_expected_shapes() {
        let lin = curve(CurveKind::Linear, -1.0, 1.0, 1.0, 0.0);
        assert!((lin.eval(0.25) - 0.75).abs() < 1e-9);
        let q = curve(CurveKind::Quadratic, 1.0, 2.0, 0.0, 0.0);
        assert!((q.eval(0.5) - 0.25).abs() < 1e-9);
        let lg = curve(CurveKind::Logistic, 10.0, 1.0, 0.0, 0.5);
        assert!((lg.eval(0.5) - 0.5).abs() < 1e-9 && lg.eval(1.0) > 0.99);
        let lt = curve(CurveKind::Logit, 10.0, 1.0, 0.5, 0.0);
        assert!((lt.eval(0.5) - 0.5).abs() < 1e-9 && lt.eval(0.0) == 0.0);
        let mut inv = lin.clone();
        inv.invert = true;
        assert!((inv.eval(0.25) - 0.25).abs() < 1e-9);
    }

    fn set(toml_src: &str) -> UtilitySet {
        toml::from_str(toml_src).unwrap()
    }

    #[test]
    fn sweep_detects_never_chosen() {
        let s = set(r#"
            [inputs.hp]
            min = 0
            max = 100
            [[actions]]
            name = "heal"
            [[actions.considerations]]
            input = "hp"
            curve = "linear"
            m = -1
            b = 1
            [[actions]]
            name = "attack"
            [[actions.considerations]]
            input = "hp"
            curve = "linear"
            [[actions]]
            name = "dance"
            weight = 0.1
            [[actions.considerations]]
            input = "hp"
            curve = "constant"
            b = 0.2
        "#);
        assert!(s.lint().is_empty());
        let r = sweep(&s.compile(), 11, 10_000, 1, 1e-9);
        assert!(r.exhaustive && r.samples == 11);
        assert!(r.actions[0].wins > 0 && r.actions[1].wins > 0);
        assert_eq!(r.actions[2].wins, 0);
    }

    #[test]
    fn lint_reports_unknown_inputs_and_sampling_is_seeded() {
        let s = set(r#"
            [inputs.a]
            [inputs.b]
            [inputs.c]
            [[actions]]
            name = "x"
            [[actions.considerations]]
            input = "nope"
            curve = "linear"
        "#);
        assert_eq!(s.lint().len(), 1);
        let r1 = sweep(&s.compile(), 100, 50, 9, 1e-9);
        let r2 = sweep(&s.compile(), 100, 50, 9, 1e-9);
        assert!(!r1.exhaustive);
        assert_eq!(r1.actions[0].mean, r2.actions[0].mean);
    }
}
