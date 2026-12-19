//! `retro-sfx-table`: chip-style sound-effect tables (per-frame pitch,
//! volume and duty envelopes) → validation, WAV render and compact export.
//!
//! Each effect lists per-frame arrays; shorter arrays hold their last value.
//! Export packs each effect as a header (`wave<<6 | priority<<4 | flags`,
//! base note, frame count) followed by run-length-encoded frames
//! `(run, vol<<4 | duty<<2, pitch i8)`, behind an index table of u16 LE
//! offsets. The byte size is checked against the table budget.

use crate::common::{parse_toml, Result};
use crate::synth::{note_freq, soft_clip, Voice, Wave};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Limits {
    #[serde(default = "d64")]
    pub max_frames: usize,
    #[serde(default = "d1024")]
    pub max_table_bytes: usize,
    #[serde(default = "d60")]
    pub frame_rate: u32,
}
fn d64() -> usize {
    64
}
fn d1024() -> usize {
    1024
}
fn d60() -> u32 {
    60
}
impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_frames: 64,
            max_table_bytes: 1024,
            frame_rate: 60,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Sfx {
    pub name: String,
    pub wave: Wave,
    #[serde(default = "d60n")]
    pub base_note: i32,
    #[serde(default)]
    pub priority: u8,
    #[serde(default)]
    pub short_noise: bool,
    #[serde(default)]
    pub pitch: Vec<i32>,
    #[serde(default)]
    pub volume: Vec<i32>,
    #[serde(default)]
    pub duty: Vec<i32>,
}
fn d60n() -> i32 {
    60
}

#[derive(Debug, Clone, Deserialize)]
pub struct Table {
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub sfx: Vec<Sfx>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub sfx: String,
    pub error: bool,
    pub msg: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub vol: u8,
    pub duty: u8,
    pub pitch: i8,
}

impl Sfx {
    pub fn len(&self) -> usize {
        self.pitch.len().max(self.volume.len()).max(self.duty.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn at(v: &[i32], i: usize, default: i32) -> i32 {
        v.get(i).or(v.last()).copied().unwrap_or(default)
    }
    pub fn frames(&self) -> Vec<Frame> {
        (0..self.len())
            .map(|i| Frame {
                vol: Self::at(&self.volume, i, 15).clamp(0, 15) as u8,
                duty: Self::at(&self.duty, i, 2).clamp(0, 3) as u8,
                pitch: Self::at(&self.pitch, i, 0).clamp(-128, 127) as i8,
            })
            .collect()
    }
}

pub fn load(text: &str, what: &str) -> Result<Table> {
    parse_toml(what, text)
}

pub fn validate(t: &Table) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut names = HashSet::new();
    for s in &t.sfx {
        let mut e = |error: bool, msg: String| {
            out.push(Issue {
                sfx: s.name.clone(),
                error,
                msg,
            })
        };
        if s.name.is_empty() {
            e(true, "empty name".into());
        }
        if !names.insert(s.name.clone()) {
            e(true, "duplicate name".into());
        }
        if s.is_empty() {
            e(true, "no frames (pitch/volume/duty all empty)".into());
        }
        if s.len() > t.limits.max_frames {
            e(
                true,
                format!(
                    "{} frames exceed the limit of {}",
                    s.len(),
                    t.limits.max_frames
                ),
            );
        }
        if s.priority > 3 {
            e(true, format!("priority {} not in 0..=3", s.priority));
        }
        if let Some(v) = s.volume.iter().find(|v| !(0..=15).contains(*v)) {
            e(true, format!("volume {v} not in 0..=15"));
        }
        if let Some(v) = s.duty.iter().find(|v| !(0..=3).contains(*v)) {
            e(true, format!("duty {v} not in 0..=3"));
        }
        if let Some(p) = s
            .pitch
            .iter()
            .find(|p| !(-128..=127).contains(*p) || !(0..=127).contains(&(s.base_note + **p)))
        {
            e(
                true,
                format!(
                    "pitch offset {p} leaves the note range from base {}",
                    s.base_note
                ),
            );
        }
        if !(0..=127).contains(&s.base_note) {
            e(true, format!("base_note {} not in 0..=127", s.base_note));
        }
        if s.wave == Wave::Noise && !s.duty.is_empty() {
            e(false, "duty has no effect on noise".into());
        }
        if s.volume.last().is_some_and(|v| *v != 0) {
            e(
                false,
                "does not end at volume 0 (will click when cut)".into(),
            );
        }
    }
    let bytes = export_bin(t).len();
    if bytes > t.limits.max_table_bytes {
        out.push(Issue {
            sfx: "*".into(),
            error: true,
            msg: format!(
                "table needs {bytes} bytes, budget {}",
                t.limits.max_table_bytes
            ),
        });
    }
    out
}

fn wave_id(w: Wave) -> u8 {
    match w {
        Wave::Pulse => 0,
        Wave::Triangle => 1,
        Wave::Noise => 2,
        Wave::Saw => 3,
    }
}

/// Encode one effect: header + RLE frames.
pub fn encode_sfx(s: &Sfx) -> Vec<u8> {
    let frames = s.frames();
    let mut out = vec![
        (wave_id(s.wave) << 6) | ((s.priority & 3) << 4) | (s.short_noise as u8),
        s.base_note.clamp(0, 127) as u8,
        frames.len().min(255) as u8,
    ];
    let mut i = 0;
    while i < frames.len() {
        let mut run = 1;
        while i + run < frames.len() && frames[i + run] == frames[i] && run < 255 {
            run += 1;
        }
        let f = frames[i];
        out.extend([run as u8, (f.vol << 4) | (f.duty << 2), f.pitch as u8]);
        i += run;
    }
    out
}

/// Decode frames from an encoded effect (inverse of [`encode_sfx`]).
pub fn decode_frames(d: &[u8]) -> Vec<Frame> {
    let n = d.get(2).copied().unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(n);
    for c in d.get(3..).unwrap_or(&[]).chunks_exact(3) {
        let f = Frame {
            vol: c[1] >> 4,
            duty: (c[1] >> 2) & 3,
            pitch: c[2] as i8,
        };
        out.extend(std::iter::repeat_n(f, c[0] as usize));
    }
    out.truncate(n);
    out
}

/// Index table (count, u16 LE offsets) followed by every encoded effect.
pub fn export_bin(t: &Table) -> Vec<u8> {
    let bodies: Vec<Vec<u8>> = t.sfx.iter().map(encode_sfx).collect();
    let mut out = vec![bodies.len() as u8];
    let mut off = 1 + 2 * bodies.len();
    for b in &bodies {
        out.extend((off as u16).to_le_bytes());
        off += b.len();
    }
    for b in bodies {
        out.extend(b);
    }
    out
}

/// Assembler-style listing (generic `.byte` directives) of the binary table.
pub fn export_asm(t: &Table) -> String {
    let mut s = String::from("; sound-effect table generated by retro-sfx-table\nsfx_table:\n");
    s.push_str(&format!("    .byte {}\n", t.sfx.len()));
    for sfx in &t.sfx {
        s.push_str(&format!("    .word sfx_{}\n", sfx.name));
    }
    for sfx in &t.sfx {
        let b = encode_sfx(sfx);
        s.push_str(&format!("sfx_{}:  ; {} frames\n", sfx.name, sfx.len()));
        for chunk in b.chunks(12) {
            let hex: Vec<String> = chunk.iter().map(|x| format!("${x:02x}")).collect();
            s.push_str(&format!("    .byte {}\n", hex.join(",")));
        }
    }
    s
}

pub fn render(s: &Sfx, rate: u32, frame_rate: u32, seed: u64) -> Vec<f32> {
    let mut v = Voice::new(s.wave, seed);
    v.short_noise = s.short_noise;
    let spf = rate as f64 / frame_rate as f64;
    let mut out = Vec::new();
    let mut acc = 0f64;
    for f in s.frames() {
        acc += spf;
        let n = acc as usize;
        acc -= n as f64;
        let mut buf = vec![0f32; n];
        v.render(
            note_freq((s.base_note + f.pitch as i32) as f32),
            f.vol,
            f.duty,
            rate as f32,
            0.8,
            &mut buf,
        );
        out.extend(buf);
    }
    soft_clip(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = r#"
[limits]
max_frames = 16
max_table_bytes = 64
[[sfx]]
name = "blip"
wave = "pulse"
pitch = [0, 12]
volume = [15, 15, 15, 8, 0]
"#;

    #[test]
    fn rle_round_trip_and_hold_last() {
        let t = load(T, "t").unwrap();
        let s = &t.sfx[0];
        assert_eq!(s.len(), 5);
        let f = s.frames();
        assert_eq!(f[4].pitch, 12);
        let enc = encode_sfx(s);
        // frames: (15,0),(15,12)x2,(8,12),(0,12) -> 4 runs
        assert_eq!(enc.len(), 3 + 4 * 3);
        assert_eq!(decode_frames(&enc), f);
    }

    #[test]
    fn validation_catches_errors() {
        let bad = T
            .replace("volume = [15, 15, 15, 8, 0]", "volume = [15, 99, 3]")
            .replace("max_frames = 16", "max_frames = 2");
        let t = load(&bad, "t").unwrap();
        let issues = validate(&t);
        assert!(issues
            .iter()
            .any(|i| i.error && i.msg.contains("volume 99")));
        assert!(issues.iter().any(|i| i.error && i.msg.contains("exceed")));
        assert!(issues.iter().any(|i| !i.error && i.msg.contains("click")));
        assert!(validate(&load(T, "t").unwrap()).is_empty());
    }

    #[test]
    fn render_has_expected_length() {
        let t = load(T, "t").unwrap();
        let w = render(&t.sfx[0], 6000, 60, 1);
        assert_eq!(w.len(), 500);
        assert!(export_asm(&t).contains("sfx_blip:"));
    }
}
