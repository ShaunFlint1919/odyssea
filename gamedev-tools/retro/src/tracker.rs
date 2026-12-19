//! `retro-tracker`: a minimal, original plain-text tracker module format
//! (".rtm") with validation and a chip-style WAV renderer.
//!
//! ```text
//! title "Song name"
//! speed 6            # ticks per row
//! tickrate 60        # ticks per second
//! rows 16            # rows per pattern
//! channels pulse pulse triangle noise
//! inst 01 pulse duty=2 vol=12 decay=1
//! pattern 00
//! C-4 01 ... | --- .. ... | C-2 02 ... | C-5 03 V08
//! end
//! order 00 00
//! ```
//!
//! A cell is `NOTE INST EFFECT`. Notes are `C-4`, `F#3`, `---` (nothing) or
//! `===` (note off). Effects: `Axy` arpeggio, `Uxx`/`Dxx` pitch slide up/down
//! in 1/16 semitones per tick, `Vxx` volume (00–0F), `Pxx` duty (00–03),
//! `Fxx` speed (01–1F), `...` none. `decay` is volume lost per 8 ticks.

use crate::common::Result;
use crate::synth::{note_freq, soft_clip, Voice, Wave};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct Instrument {
    pub wave: Wave,
    pub duty: u8,
    pub vol: u8,
    pub decay: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Note {
    None,
    Off,
    On(u8),
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Cell {
    pub note: Note,
    pub inst: Option<u8>,
    pub effect: Option<(char, u8)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Module {
    pub title: String,
    pub speed: u32,
    pub tickrate: u32,
    pub rows: usize,
    pub channels: Vec<Wave>,
    pub instruments: BTreeMap<u8, Instrument>,
    pub patterns: BTreeMap<u8, Vec<Vec<Cell>>>,
    pub order: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diag {
    pub line: usize,
    pub error: bool,
    pub msg: String,
}

const NAMES: [&str; 12] = [
    "C-", "C#", "D-", "D#", "E-", "F-", "F#", "G-", "G#", "A-", "A#", "B-",
];

/// Parse `C-4` style notes into MIDI-style numbers (C-4 = 60).
pub fn parse_note(s: &str) -> Option<Note> {
    match s {
        "---" => return Some(Note::None),
        "===" => return Some(Note::Off),
        _ => {}
    }
    if s.len() != 3 {
        return None;
    }
    let semi = NAMES.iter().position(|n| *n == &s[..2])? as i32;
    let oct = s[2..].parse::<i32>().ok()?;
    let n = (oct + 1) * 12 + semi;
    (0..=127).contains(&n).then_some(Note::On(n as u8))
}

fn hex2(s: &str) -> Option<u8> {
    (s.len() == 2)
        .then(|| u8::from_str_radix(s, 16).ok())
        .flatten()
}

fn wave_range(w: Wave) -> (u8, u8) {
    match w {
        Wave::Pulse | Wave::Saw => (24, 107), // C-1 .. B-7
        Wave::Triangle => (24, 95),           // C-1 .. B-6
        Wave::Noise => (0, 127),
    }
}

/// Remove a `#` comment. `#` only starts a comment at the beginning of a
/// line or after whitespace, so sharp notes such as `F#3` survive.
fn strip_comment(raw: &str) -> &str {
    let b = raw.as_bytes();
    for (i, ch) in b.iter().enumerate() {
        if *ch == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            return &raw[..i];
        }
    }
    raw
}

/// Parse and validate. Returns the module (best effort) and diagnostics.
pub fn parse(text: &str) -> (Module, Vec<Diag>) {
    let mut m = Module {
        title: String::new(),
        speed: 6,
        tickrate: 60,
        rows: 64,
        channels: vec![Wave::Pulse, Wave::Pulse, Wave::Triangle, Wave::Noise],
        instruments: BTreeMap::new(),
        patterns: BTreeMap::new(),
        order: Vec::new(),
    };
    let mut d = Vec::new();
    let mut err = |line: usize, msg: String| {
        d.push(Diag {
            line,
            error: true,
            msg,
        })
    };
    let mut current: Option<(u8, usize)> = None;
    let mut cell_lines: Vec<(u8, usize, Vec<Cell>)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let ln = i + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some((pid, _)) = current {
            if line == "end" {
                current = None;
                continue;
            }
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            if cells.len() != m.channels.len() {
                err(
                    ln,
                    format!(
                        "row has {} cells, expected {} channels",
                        cells.len(),
                        m.channels.len()
                    ),
                );
                continue;
            }
            let mut row = Vec::new();
            for (ch, c) in cells.iter().enumerate() {
                let t: Vec<&str> = c.split_whitespace().collect();
                if t.len() != 3 {
                    err(
                        ln,
                        format!("channel {ch}: cell '{c}' needs NOTE INST EFFECT"),
                    );
                    row.push(Cell {
                        note: Note::None,
                        inst: None,
                        effect: None,
                    });
                    continue;
                }
                let note = parse_note(t[0]).unwrap_or_else(|| {
                    err(ln, format!("channel {ch}: bad note '{}'", t[0]));
                    Note::None
                });
                let inst = if t[1] == ".." {
                    None
                } else {
                    let v = hex2(t[1]);
                    if v.is_none() {
                        err(ln, format!("channel {ch}: bad instrument '{}'", t[1]));
                    }
                    v
                };
                let effect = if t[2] == "..." {
                    None
                } else {
                    let mut chars = t[2].chars();
                    let k = chars.next().unwrap_or('?');
                    match (k, hex2(chars.as_str())) {
                        ('A' | 'U' | 'D' | 'V' | 'P' | 'F', Some(v)) => Some((k, v)),
                        _ => {
                            err(ln, format!("channel {ch}: bad effect '{}'", t[2]));
                            None
                        }
                    }
                };
                row.push(Cell { note, inst, effect });
            }
            cell_lines.push((pid, ln, row));
            continue;
        }
        let mut w = line.split_whitespace();
        let kw = w.next().unwrap_or("");
        let rest: Vec<&str> = w.collect();
        let num = |r: &[&str]| r.first().and_then(|s| s.parse::<u32>().ok());
        match kw {
            "title" => m.title = rest.join(" ").trim_matches('"').to_string(),
            "speed" => match num(&rest) {
                Some(v @ 1..=31) => m.speed = v,
                _ => err(ln, "speed must be 1..=31".into()),
            },
            "tickrate" => match num(&rest) {
                Some(v @ 10..=1000) => m.tickrate = v,
                _ => err(ln, "tickrate must be 10..=1000".into()),
            },
            "rows" => match num(&rest) {
                Some(v @ 1..=256) => m.rows = v as usize,
                _ => err(ln, "rows must be 1..=256".into()),
            },
            "channels" => {
                let ws: Vec<Option<Wave>> = rest.iter().map(|s| Wave::parse(s)).collect();
                if ws.is_empty() || ws.len() > 8 || ws.iter().any(Option::is_none) {
                    err(ln, "channels: 1..=8 of pulse/triangle/noise/saw".into());
                } else {
                    m.channels = ws.into_iter().flatten().collect();
                }
            }
            "inst" => {
                let id = rest.first().and_then(|s| hex2(s));
                let wave = rest.get(1).and_then(|s| Wave::parse(s));
                let (Some(id), Some(wave)) = (id, wave) else {
                    err(ln, "inst needs a 2-digit hex id and a wave".into());
                    continue;
                };
                let mut ins = Instrument {
                    wave,
                    duty: 2,
                    vol: 15,
                    decay: 0,
                };
                for kv in &rest[2..] {
                    let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                    let v: Option<u8> = v.parse().ok();
                    match (k, v) {
                        ("duty", Some(v @ 0..=3)) => ins.duty = v,
                        ("vol", Some(v @ 0..=15)) => ins.vol = v,
                        ("decay", Some(v @ 0..=15)) => ins.decay = v,
                        _ => err(ln, format!("inst {id:02X}: bad parameter '{kv}'")),
                    }
                }
                if m.instruments.insert(id, ins).is_some() {
                    err(ln, format!("instrument {id:02X} defined twice"));
                }
            }
            "pattern" => match rest.first().and_then(|s| hex2(s)) {
                Some(id) => {
                    if m.patterns.insert(id, Vec::new()).is_some() {
                        err(ln, format!("pattern {id:02X} defined twice"));
                    }
                    current = Some((id, ln));
                }
                None => err(ln, "pattern needs a 2-digit hex id".into()),
            },
            "order" => {
                for s in &rest {
                    match hex2(s) {
                        Some(v) => m.order.push(v),
                        None => err(ln, format!("bad order entry '{s}'")),
                    }
                }
            }
            _ => err(ln, format!("unknown directive '{kw}'")),
        }
    }
    if let Some((pid, ln)) = current {
        err(ln, format!("pattern {pid:02X} is missing 'end'"));
    }
    // Semantic checks need the final channel list / instruments.
    for (pid, ln, row) in cell_lines {
        for (ch, c) in row.iter().enumerate() {
            let wave = m.channels[ch];
            if let Some(id) = c.inst {
                match m.instruments.get(&id) {
                    None => err(ln, format!("channel {ch}: unknown instrument {id:02X}")),
                    Some(ins) if ins.wave != wave => err(
                        ln,
                        format!(
                            "channel {ch}: instrument {id:02X} is {:?} but channel is {wave:?}",
                            ins.wave
                        ),
                    ),
                    _ => {}
                }
            }
            if let Note::On(n) = c.note {
                let (lo, hi) = wave_range(wave);
                if n < lo || n > hi {
                    err(ln, format!("channel {ch}: note out of range for {wave:?}"));
                }
            }
            match c.effect {
                Some(('V', v)) if v > 15 => err(ln, "volume effect must be 00..0F".into()),
                Some(('P', v)) if v > 3 => err(ln, "duty effect must be 00..03".into()),
                Some(('F', v)) if v == 0 || v > 31 => err(ln, "speed effect must be 01..1F".into()),
                _ => {}
            }
        }
        if let Some(p) = m.patterns.get_mut(&pid) {
            p.push(row);
        }
    }
    for (id, p) in &m.patterns {
        if p.len() > m.rows {
            err(
                0,
                format!("pattern {id:02X} has {} rows, limit {}", p.len(), m.rows),
            );
        }
        if p.is_empty() {
            err(0, format!("pattern {id:02X} is empty"));
        }
    }
    if m.order.is_empty() {
        err(0, "order list is empty".into());
    }
    let used: HashSet<u8> = m.order.iter().copied().collect();
    for o in &m.order {
        if !m.patterns.contains_key(o) {
            err(0, format!("order references undefined pattern {o:02X}"));
        }
    }
    for id in m.patterns.keys().filter(|k| !used.contains(k)) {
        d.push(Diag {
            line: 0,
            error: false,
            msg: format!("pattern {id:02X} is never played"),
        });
    }
    d.sort_by_key(|x| if x.line == 0 { usize::MAX } else { x.line });
    (m, d)
}

#[derive(Clone)]
struct ChanState {
    voice: Voice,
    note: f32,
    vol: f32,
    duty: u8,
    decay: f32,
    active: bool,
    arp: Option<(u8, u8)>,
    slide: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderStats {
    pub rows_played: usize,
    pub ticks: usize,
    pub seconds: f32,
    pub notes_per_channel: Vec<usize>,
    pub peak_before_clip: f32,
}

/// Render the module to mono samples at `rate` Hz.
pub fn render(m: &Module, rate: u32, seed: u64) -> Result<(Vec<f32>, RenderStats)> {
    let mut ch: Vec<ChanState> = m
        .channels
        .iter()
        .enumerate()
        .map(|(i, w)| ChanState {
            voice: Voice::new(*w, seed.wrapping_add(i as u64 * 7919)),
            note: 60.0,
            vol: 0.0,
            duty: 2,
            decay: 0.0,
            active: false,
            arp: None,
            slide: 0.0,
        })
        .collect();
    let mut speed = m.speed;
    let mut out = Vec::new();
    let mut acc = 0f64;
    let spt = rate as f64 / m.tickrate as f64;
    let mut notes = vec![0usize; ch.len()];
    let (mut rows_played, mut ticks) = (0, 0);
    let gain = 0.9 / ch.len() as f32;
    for pid in &m.order {
        let Some(pat) = m.patterns.get(pid) else {
            continue;
        };
        for row in pat {
            rows_played += 1;
            for (c, cell) in row.iter().enumerate() {
                let st = &mut ch[c];
                st.arp = None;
                st.slide = 0.0;
                let ins = cell.inst.and_then(|i| m.instruments.get(&i));
                match cell.note {
                    Note::On(n) => {
                        notes[c] += 1;
                        st.note = n as f32;
                        st.active = true;
                        if let Some(ins) =
                            ins.or_else(|| m.instruments.values().find(|i| i.wave == m.channels[c]))
                        {
                            st.vol = ins.vol as f32;
                            st.duty = ins.duty;
                            st.decay = ins.decay as f32 / 8.0;
                        }
                    }
                    Note::Off => st.active = false,
                    Note::None => {}
                }
                match cell.effect {
                    Some(('A', v)) => st.arp = Some((v >> 4, v & 15)),
                    Some(('U', v)) => st.slide = v as f32 / 16.0,
                    Some(('D', v)) => st.slide = -(v as f32) / 16.0,
                    Some(('V', v)) => st.vol = v.min(15) as f32,
                    Some(('P', v)) => st.duty = v & 3,
                    Some(('F', v)) => speed = (v as u32).clamp(1, 31),
                    _ => {}
                }
            }
            for t in 0..speed {
                ticks += 1;
                acc += spt;
                let n = acc as usize;
                acc -= n as f64;
                let mut buf = vec![0f32; n];
                for st in ch.iter_mut() {
                    if !st.active || st.vol <= 0.0 {
                        continue;
                    }
                    let arp = match st.arp {
                        Some((x, y)) => [0, x, y][(t % 3) as usize] as f32,
                        None => 0.0,
                    };
                    st.note = (st.note + st.slide).clamp(0.0, 127.0);
                    let f = note_freq(st.note + arp);
                    st.voice.render(
                        f,
                        st.vol.round() as u8,
                        st.duty,
                        rate as f32,
                        gain,
                        &mut buf,
                    );
                    st.vol = (st.vol - st.decay).max(0.0);
                }
                out.extend(buf);
            }
        }
    }
    let peak = soft_clip(&mut out);
    let stats = RenderStats {
        rows_played,
        ticks,
        seconds: out.len() as f32 / rate as f32,
        notes_per_channel: notes,
        peak_before_clip: peak,
    };
    Ok((out, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONG: &str = "title \"t\"\nspeed 3\ntickrate 60\nrows 4\nchannels pulse noise\n\
inst 01 pulse duty=1 vol=12 decay=2\ninst 02 noise vol=9\n\
pattern 00\nC-4 01 ... | C-5 02 ...\nE-4 .. A47 | --- .. ...\n=== .. ... | === .. ...\n--- .. ... | --- .. ...\nend\norder 00 00\n";

    #[test]
    fn parses_valid_song() {
        let (m, d) = parse(SONG);
        assert!(d.iter().all(|x| !x.error), "{d:?}");
        assert_eq!(m.patterns[&0].len(), 4);
        assert_eq!(parse_note("A-4"), Some(Note::On(69)));
        assert_eq!(m.patterns[&0][1][0].effect, Some(('A', 0x47)));
    }

    #[test]
    fn reports_semantic_errors() {
        let bad = SONG
            .replace("C-5 02", "C-5 01")
            .replace("order 00 00", "order 00 05");
        let (_, d) = parse(&bad);
        let msgs: Vec<&str> = d
            .iter()
            .filter(|x| x.error)
            .map(|x| x.msg.as_str())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("is Pulse but channel is Noise")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("undefined pattern 05")));
    }

    #[test]
    fn render_length_matches_timing() {
        let (m, _) = parse(SONG);
        let (s, st) = render(&m, 22050, 1).unwrap();
        // 8 rows * 3 ticks at 60 Hz = 0.4 s
        assert_eq!(st.ticks, 24);
        assert!((s.len() as f32 - 0.4 * 22050.0).abs() <= 2.0);
        assert!(s.iter().any(|v| v.abs() > 0.05));
    }
}
