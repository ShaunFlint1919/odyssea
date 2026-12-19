//! Frame profiler analysis over Chrome-trace JSON ("X" complete events or
//! "B"/"E" pairs): per-scope self/inclusive time, hot call paths, frames over
//! budget and flamegraph folded stacks.

use crate::common::{EngError, Result, Rng};
use crate::hash::FastMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RawEvent {
    pub name: String,
    pub ph: String,
    pub ts: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur: Option<f64>,
    #[serde(default)]
    pub tid: u64,
    #[serde(default)]
    pub pid: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TraceFile {
    Object {
        #[serde(rename = "traceEvents")]
        trace_events: Vec<RawEvent>,
    },
    Array(Vec<RawEvent>),
}

/// Normalized span (µs), names interned to ids.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    pub tid: u64,
    pub name: u32,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Default)]
pub struct Trace {
    pub names: Vec<String>,
    pub spans: Vec<Span>,
}

impl Trace {
    pub fn parse_json(text: &str) -> Result<Trace> {
        let f: TraceFile =
            serde_json::from_str(text).map_err(|e| EngError::Parse(e.to_string()))?;
        let evs = match f {
            TraceFile::Object { trace_events } => trace_events,
            TraceFile::Array(a) => a,
        };
        Trace::from_events(&evs)
    }

    pub fn from_events(evs: &[RawEvent]) -> Result<Trace> {
        let mut t = Trace::default();
        let mut ids: HashMap<String, u32> = HashMap::new();
        let mut open: HashMap<u64, Vec<(u32, f64)>> = HashMap::new();
        let mut intern = |t: &mut Trace, s: &str| -> u32 {
            if let Some(&i) = ids.get(s) {
                return i;
            }
            let i = t.names.len() as u32;
            t.names.push(s.to_string());
            ids.insert(s.to_string(), i);
            i
        };
        for e in evs {
            let tid = (e.pid << 32) ^ e.tid;
            match e.ph.as_str() {
                "X" => {
                    let name = intern(&mut t, &e.name);
                    let dur = e.dur.unwrap_or(0.0).max(0.0);
                    t.spans.push(Span {
                        tid,
                        name,
                        start: e.ts,
                        end: e.ts + dur,
                    });
                }
                "B" => {
                    let name = intern(&mut t, &e.name);
                    open.entry(tid).or_default().push((name, e.ts));
                }
                "E" => {
                    let (name, start) =
                        open.get_mut(&tid).and_then(|v| v.pop()).ok_or_else(|| {
                            EngError::Invalid(format!(
                                "unmatched E event '{}' at ts {}",
                                e.name, e.ts
                            ))
                        })?;
                    t.spans.push(Span {
                        tid,
                        name,
                        start,
                        end: e.ts.max(start),
                    });
                }
                _ => {} // counters, metadata, instants: ignored
            }
        }
        if let Some((tid, v)) = open.iter().find(|(_, v)| !v.is_empty()) {
            return Err(EngError::Invalid(format!(
                "{} unclosed B event(s) on tid {tid}",
                v.len()
            )));
        }
        // Parent-before-child order: by thread, start asc, longer first.
        t.spans.sort_by(|a, b| {
            a.tid
                .cmp(&b.tid)
                .then(a.start.total_cmp(&b.start))
                .then(b.end.total_cmp(&a.end))
        });
        Ok(t)
    }

    /// Synthetic game-loop trace: `frames` frames of nested engine scopes;
    /// roughly every 13th frame spikes (e.g. GC / streaming hitch).
    pub fn synthetic(frames: usize, seed: u64) -> Vec<RawEvent> {
        let mut r = Rng::new(seed);
        let mut ev = Vec::with_capacity(frames * 24);
        let mut ts = 0.0f64;
        let tree: &[(&str, &[&str])] = &[
            ("Input", &[]),
            ("Update", &["AI", "Animation", "Scripts"]),
            ("Physics", &["Broadphase", "Narrowphase", "Solver"]),
            ("Render", &["Cull", "BuildCmds", "Submit"]),
            ("Audio", &[]),
        ];
        for f in 0..frames {
            let spike = if f % 13 == 7 {
                rr(&mut r, 4.0, 12.0)
            } else {
                0.0
            };
            let f0 = ts;
            let mut cur = ts + 5.0;
            for (k, (sys, kids)) in tree.iter().enumerate() {
                let s0 = cur;
                cur += rr(&mut r, 10.0, 40.0);
                for kid in kids.iter() {
                    let d = rr(&mut r, 200.0, 1500.0) * if k == 2 { 1.0 + spike } else { 1.0 };
                    ev.push(ev_x(kid, cur, d));
                    cur += d + rr(&mut r, 5.0, 30.0);
                }
                cur += rr(&mut r, 20.0, 300.0);
                ev.push(ev_x(sys, s0, cur - s0));
                cur += 5.0;
            }
            ev.push(ev_x("Frame", f0, cur - f0 + 10.0));
            ts = cur + 20.0;
        }
        ev
    }
}

fn rr(r: &mut Rng, lo: f64, hi: f64) -> f64 {
    lo + (hi - lo) * r.f32() as f64
}

fn ev_x(name: &str, ts: f64, dur: f64) -> RawEvent {
    RawEvent {
        name: name.into(),
        ph: "X".into(),
        ts,
        dur: Some(dur),
        tid: 1,
        pid: 1,
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ScopeStat {
    pub calls: u64,
    pub inclusive_us: f64,
    pub self_us: f64,
    pub max_inclusive_us: f64,
}

/// Reusable analyzer: all tables keep capacity across runs (allocation-free
/// in steady state, so it can be benchmarked honestly).
#[derive(Default)]
pub struct Analyzer {
    pub by_name: Vec<ScopeStat>,
    pub path_self: Vec<f64>,
    pub path_parent: Vec<u32>,
    pub path_name: Vec<u32>,
    path_ids: FastMap<u64, u32>,
    stack: Vec<(usize, u32, f64)>,
    pub frames: Vec<(f64, f64)>,
    /// Sum of inclusive time of top-level spans (equals the sum of all self times).
    pub root_us: f64,
}

pub const ROOT: u32 = u32::MAX;

impl Analyzer {
    pub fn analyze(&mut self, t: &Trace, frame_name: Option<u32>) {
        self.by_name.clear();
        self.by_name.resize(t.names.len(), ScopeStat::default());
        self.path_self.clear();
        self.path_parent.clear();
        self.path_name.clear();
        self.path_ids.clear();
        self.frames.clear();
        self.stack.clear();
        self.root_us = 0.0;
        let mut cur_tid = u64::MAX;
        for (i, s) in t.spans.iter().enumerate() {
            if s.tid != cur_tid {
                self.close_until(t, f64::INFINITY);
                cur_tid = s.tid;
            }
            self.close_until(t, s.start);
            let parent = self.stack.last().map_or(ROOT, |e| e.1);
            let key = ((parent as u64) << 32) | s.name as u64;
            let path = match self.path_ids.get(&key) {
                Some(&p) => p,
                None => {
                    let p = self.path_self.len() as u32;
                    self.path_ids.insert(key, p);
                    self.path_self.push(0.0);
                    self.path_parent.push(parent);
                    self.path_name.push(s.name);
                    p
                }
            };
            if self.stack.is_empty() && Some(s.name) == frame_name {
                self.frames.push((s.start, s.end - s.start));
            }
            self.stack.push((i, path, 0.0));
        }
        self.close_until(t, f64::INFINITY);
    }

    fn close_until(&mut self, t: &Trace, start: f64) {
        while let Some(&(i, path, child)) = self.stack.last() {
            let s = t.spans[i];
            if s.end > start {
                break;
            }
            self.stack.pop();
            let incl = s.end - s.start;
            let selft = (incl - child).max(0.0);
            let st = &mut self.by_name[s.name as usize];
            st.calls += 1;
            st.inclusive_us += incl;
            st.self_us += selft;
            st.max_inclusive_us = st.max_inclusive_us.max(incl);
            self.path_self[path as usize] += selft;
            match self.stack.last_mut() {
                Some(top) => top.2 += incl,
                None => self.root_us += incl,
            }
        }
    }

    pub fn path_string(&self, t: &Trace, mut p: u32) -> String {
        let mut parts = Vec::new();
        while p != ROOT {
            parts.push(t.names[self.path_name[p as usize] as usize].as_str());
            p = self.path_parent[p as usize];
        }
        parts.reverse();
        parts.join(";")
    }

    /// Brendan-Gregg folded stacks ("a;b;c <self µs>"), sorted by path.
    pub fn folded(&self, t: &Trace) -> String {
        let mut lines: Vec<String> = (0..self.path_self.len() as u32)
            .filter(|&p| self.path_self[p as usize] > 0.0)
            .map(|p| {
                format!(
                    "{} {}",
                    self.path_string(t, p),
                    self.path_self[p as usize].round() as u64
                )
            })
            .collect();
        lines.sort();
        lines.join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn x(name: &str, ts: f64, dur: f64) -> RawEvent {
        ev_x(name, ts, dur)
    }

    #[test]
    fn self_and_inclusive_times() {
        let evs = vec![
            x("Frame", 0.0, 100.0),
            x("Update", 10.0, 50.0),
            x("AI", 15.0, 20.0),
            x("Render", 70.0, 25.0),
            x("Frame", 120.0, 40.0),
            x("Update", 125.0, 10.0),
        ];
        let t = Trace::from_events(&evs).unwrap();
        let mut a = Analyzer::default();
        let frame = t.names.iter().position(|n| n == "Frame").map(|i| i as u32);
        a.analyze(&t, frame);
        let id = |n: &str| t.names.iter().position(|x| x == n).unwrap();
        let f = a.by_name[id("Frame")];
        assert_eq!(
            (f.calls, f.inclusive_us, f.self_us),
            (2, 140.0, 140.0 - 75.0 - 10.0)
        );
        let u = a.by_name[id("Update")];
        assert_eq!((u.calls, u.inclusive_us, u.self_us), (2, 60.0, 40.0));
        assert_eq!(a.frames, vec![(0.0, 100.0), (120.0, 40.0)]);
        let total_self: f64 = a.path_self.iter().sum();
        assert_eq!(total_self, 140.0, "self times partition root time");
        let folded = a.folded(&t);
        assert!(folded.contains("Frame;Update;AI 20\n"));
        assert!(folded.contains("Frame;Update 40\n"));
    }

    #[test]
    fn begin_end_pairs_and_errors() {
        let evs = vec![
            RawEvent {
                name: "A".into(),
                ph: "B".into(),
                ts: 0.0,
                dur: None,
                tid: 2,
                pid: 0,
            },
            RawEvent {
                name: "B".into(),
                ph: "B".into(),
                ts: 1.0,
                dur: None,
                tid: 2,
                pid: 0,
            },
            RawEvent {
                name: "B".into(),
                ph: "E".into(),
                ts: 4.0,
                dur: None,
                tid: 2,
                pid: 0,
            },
            RawEvent {
                name: "A".into(),
                ph: "E".into(),
                ts: 10.0,
                dur: None,
                tid: 2,
                pid: 0,
            },
        ];
        let t = Trace::from_events(&evs).unwrap();
        assert_eq!(t.spans.len(), 2);
        let mut a = Analyzer::default();
        a.analyze(&t, None);
        assert_eq!(a.by_name[0].self_us, 7.0);
        assert!(Trace::from_events(&evs[..3]).is_err(), "unclosed B");
        assert!(Trace::from_events(&evs[2..]).is_err(), "unmatched E");
    }

    #[test]
    fn synthetic_has_spike_frames() {
        let evs = Trace::synthetic(30, 1);
        let t = Trace::from_events(&evs).unwrap();
        let mut a = Analyzer::default();
        a.analyze(
            &t,
            Some(t.names.iter().position(|n| n == "Frame").unwrap() as u32),
        );
        assert_eq!(a.frames.len(), 30);
        let max = a.frames.iter().map(|f| f.1).fold(0.0, f64::max);
        let min = a.frames.iter().map(|f| f.1).fold(f64::MAX, f64::min);
        assert!(max > 2.0 * min);
    }
}
