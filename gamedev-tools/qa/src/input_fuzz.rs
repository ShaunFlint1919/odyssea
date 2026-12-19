//! Seeded input-sequence fuzzer with delta-debugging shrinker.
//!
//! Input recordings are JSONL: one `{"frame":N,"action":"left","down":true}`
//! per line. A built-in toy state machine serves as the sample predicate: it
//! contains a deliberate bug that only triggers under a specific combination
//! of simultaneous opposite directions, a held jump and rapid pause toggling.

use crate::common::{QaError, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Left,
    Right,
    Up,
    Down,
    Jump,
    Attack,
    Pause,
}

pub const ALL_ACTIONS: [Action; 7] = [
    Action::Left,
    Action::Right,
    Action::Up,
    Action::Down,
    Action::Jump,
    Action::Attack,
    Action::Pause,
];

impl Action {
    fn opposite(self) -> Option<Action> {
        match self {
            Action::Left => Some(Action::Right),
            Action::Right => Some(Action::Left),
            Action::Up => Some(Action::Down),
            Action::Down => Some(Action::Up),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEvent {
    pub frame: u32,
    pub action: Action,
    pub down: bool,
}

/// Weights for the edge-case biased generator.
#[derive(Debug, Clone)]
pub struct GenConfig {
    pub frames: u32,
    /// Mean events per frame.
    pub density: f64,
    pub p_rapid_toggle: f64,
    pub p_opposites: f64,
    pub p_pause_spam: f64,
}

impl Default for GenConfig {
    fn default() -> Self {
        GenConfig {
            frames: 600,
            density: 0.3,
            p_rapid_toggle: 0.15,
            p_opposites: 0.1,
            p_pause_spam: 0.05,
        }
    }
}

/// Generate a seeded input sequence biased toward edge cases.
pub fn generate(seed: u64, cfg: &GenConfig) -> Vec<InputEvent> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    let ev = |frame, action, down| InputEvent {
        frame,
        action,
        down,
    };
    for frame in 0..cfg.frames {
        for _ in 0..rng.poisson(cfg.density) {
            let roll = rng.next_f64();
            let a = *rng.pick(&ALL_ACTIONS);
            if roll < cfg.p_rapid_toggle {
                // press/release toggling on consecutive frames
                for k in 0..4u32 {
                    out.push(ev(frame + k, a, k % 2 == 0));
                }
            } else if roll < cfg.p_rapid_toggle + cfg.p_opposites {
                // simultaneous opposite directions, held briefly
                let dir = *rng.pick(&ALL_ACTIONS[..4]);
                let opp = dir.opposite().unwrap_or(dir);
                let hold = rng.range(1, 20) as u32;
                out.push(ev(frame, dir, true));
                out.push(ev(frame, opp, true));
                out.push(ev(frame + hold, dir, false));
                out.push(ev(frame + hold, opp, false));
            } else if roll < cfg.p_rapid_toggle + cfg.p_opposites + cfg.p_pause_spam {
                for k in 0..rng.range(2, 6) as u32 {
                    out.push(ev(frame + k, Action::Pause, true));
                    out.push(ev(frame + k, Action::Pause, false));
                }
            } else {
                // ordinary press with a random hold duration
                let hold = rng.range(1, 40) as u32;
                out.push(ev(frame, a, true));
                out.push(ev(frame + hold, a, false));
            }
        }
    }
    out.retain(|e| e.frame < cfg.frames);
    out.sort_by_key(|e| e.frame);
    out
}

pub fn to_jsonl(events: &[InputEvent]) -> String {
    let mut s = String::new();
    for e in events {
        s.push_str(&serde_json::to_string(e).expect("serializable"));
        s.push('\n');
    }
    s
}

pub fn parse_jsonl(text: &str) -> Result<Vec<InputEvent>> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|e| QaError::Parse(format!("line {}: {e}", i + 1)))
        })
        .collect()
}

/// Outcome of replaying a sequence on the toy game state machine.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplayResult {
    pub ok: bool,
    pub frames_simulated: u32,
    pub failure: Option<String>,
    pub failure_frame: Option<u32>,
}

/// Toy game state machine. Its deliberate bug: if both Left and Right are
/// held together with Jump and Attack while the game is paused and unpaused
/// within one frame, the velocity integrator divides by a zero-length direction.
pub fn replay_toy(events: &[InputEvent]) -> ReplayResult {
    let mut held = [false; 7];
    let mut paused = false;
    let mut last_pause_toggle: Option<u32> = None;
    let mut x: f64 = 0.0;
    let mut last_frame = 0;
    let mut sorted = events.to_vec();
    sorted.sort_by_key(|e| e.frame);
    for e in &sorted {
        last_frame = e.frame;
        held[e.action as usize] = e.down;
        if e.action == Action::Pause && e.down {
            if paused {
                if let Some(t) = last_pause_toggle {
                    let lr = held[Action::Left as usize] && held[Action::Right as usize];
                    if lr
                        && held[Action::Jump as usize]
                        && held[Action::Attack as usize]
                        && e.frame - t <= 1
                    {
                        return ReplayResult {
                            ok: false,
                            frames_simulated: e.frame,
                            failure: Some(
                                "velocity NaN: zero-length move vector on unpause".into(),
                            ),
                            failure_frame: Some(e.frame),
                        };
                    }
                }
            }
            paused = !paused;
            last_pause_toggle = Some(e.frame);
        }
        if !paused {
            let dir = held[Action::Right as usize] as i32 - held[Action::Left as usize] as i32;
            x += dir as f64;
        }
    }
    let _ = x;
    ReplayResult {
        ok: true,
        frames_simulated: last_frame,
        failure: None,
        failure_frame: None,
    }
}

/// Classic ddmin delta debugging: returns a 1-minimal subsequence for which
/// `fails` still returns true. `input` must itself fail.
pub fn ddmin<T: Clone>(input: &[T], fails: &mut dyn FnMut(&[T]) -> bool) -> Vec<T> {
    let mut c = input.to_vec();
    let mut n = 2usize;
    while c.len() >= 2 {
        let chunk = c.len().div_ceil(n);
        let subsets: Vec<Vec<T>> = c.chunks(chunk).map(|s| s.to_vec()).collect();
        let mut reduced = false;
        for s in &subsets {
            if fails(s) {
                c = s.clone();
                n = 2;
                reduced = true;
                break;
            }
        }
        if !reduced && subsets.len() > 2 {
            for i in 0..subsets.len() {
                let comp: Vec<T> = subsets
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .flat_map(|(_, s)| s.iter().cloned())
                    .collect();
                if fails(&comp) {
                    c = comp;
                    n = (n - 1).max(2);
                    reduced = true;
                    break;
                }
            }
        }
        if !reduced {
            if n >= c.len() {
                break;
            }
            n = (n * 2).min(c.len());
        }
    }
    c
}

/// Shrink a failing sequence against the toy predicate. Returns the minimal
/// sequence and the number of predicate evaluations.
pub fn shrink_toy(events: &[InputEvent]) -> Result<(Vec<InputEvent>, usize)> {
    if replay_toy(events).ok {
        return Err(QaError::Invalid(
            "input sequence does not fail; nothing to shrink".into(),
        ));
    }
    let mut calls = 0usize;
    let mut pred = |s: &[InputEvent]| {
        calls += 1;
        !replay_toy(s).ok
    };
    let min = ddmin(events, &mut pred);
    Ok((min, calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic_and_sorted() {
        let cfg = GenConfig::default();
        let a = generate(5, &cfg);
        assert_eq!(a, generate(5, &cfg));
        assert!(a.windows(2).all(|w| w[0].frame <= w[1].frame));
        let back = parse_jsonl(&to_jsonl(&a)).unwrap();
        assert_eq!(a, back);
    }

    #[test]
    fn ddmin_finds_minimal_pair() {
        let v: Vec<u32> = (0..64).collect();
        let mut f = |s: &[u32]| s.contains(&13) && s.contains(&50);
        let m = ddmin(&v, &mut f);
        assert_eq!(m, vec![13, 50]);
    }

    #[test]
    fn toy_bug_shrinks_to_six_events() {
        let ev = |frame, action, down| InputEvent {
            frame,
            action,
            down,
        };
        let mut seq = vec![
            ev(0, Action::Attack, true),
            ev(1, Action::Left, true),
            ev(2, Action::Up, true),
            ev(3, Action::Right, true),
            ev(4, Action::Jump, true),
            ev(5, Action::Up, false),
            ev(6, Action::Pause, true),
            ev(7, Action::Pause, false),
            ev(7, Action::Pause, true),
        ];
        seq.push(ev(9, Action::Down, true));
        assert!(!replay_toy(&seq).ok);
        let (min, _) = shrink_toy(&seq).unwrap();
        assert_eq!(min.len(), 6);
        assert!(!replay_toy(&min).ok);
    }
}
