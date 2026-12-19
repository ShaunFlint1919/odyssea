//! Procedural chiptune: Markov chord progressions, motif-based rhythms,
//! chord-aware Markov melodies, bass and drums; hand-written SMF (format 0)
//! writer/reader and a square/triangle/noise WAV renderer.

use crate::rng::Rng;
use crate::{Error, Result};
use serde::Serialize;

/// MIDI ticks per quarter note.
pub const TPQ: u32 = 480;
const STEP: u32 = TPQ / 4; // one 16th note
pub const DRUM_CH: u8 = 9;

/// A note event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Note {
    pub start: u32,
    pub dur: u32,
    pub pitch: u8,
    pub vel: u8,
    pub ch: u8,
}

/// Scale intervals by name.
pub fn scale(name: &str) -> Result<&'static [u8]> {
    Ok(match name {
        "major" => &[0, 2, 4, 5, 7, 9, 11],
        "minor" => &[0, 2, 3, 5, 7, 8, 10],
        "dorian" => &[0, 2, 3, 5, 7, 9, 10],
        "harmonic" => &[0, 2, 3, 5, 7, 8, 11],
        "pentatonic" => &[0, 2, 4, 7, 9],
        "blues" => &[0, 3, 5, 6, 7, 10],
        other => return Err(Error::Invalid(format!("unknown scale '{other}'"))),
    })
}

/// Parse a key name like `C`, `F#`, `Bb` into a pitch class.
pub fn key(name: &str) -> Result<u8> {
    let mut c = name.chars();
    let base = match c.next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => return Err(Error::Invalid(format!("bad key '{name}'"))),
    };
    Ok(match c.as_str() {
        "" => base,
        "#" => (base + 1) % 12,
        "b" => (base + 11) % 12,
        _ => return Err(Error::Invalid(format!("bad key '{name}'"))),
    })
}

/// Song parameters.
#[derive(Debug, Clone)]
pub struct SongParams {
    pub key: u8,
    pub scale: &'static [u8],
    pub bars: usize,
    pub tempo: u32,
    pub drums: bool,
}

/// Generated song.
#[derive(Debug, Clone, Serialize)]
pub struct Song {
    pub tempo: u32,
    pub bars: usize,
    pub progression: Vec<usize>,
    pub notes: Vec<Note>,
}

/// Pitch of scale degree `d` (may exceed the scale length; wraps octaves) above `root`.
fn degree_pitch(scale: &[u8], root: i32, d: i32) -> i32 {
    let n = scale.len() as i32;
    root + 12 * d.div_euclid(n) + scale[d.rem_euclid(n) as usize] as i32
}

/// Diatonic chord-progression Markov chain (falls back to uniform for non-heptatonic scales).
fn progression(rng: &mut Rng, bars: usize, n_deg: usize) -> Vec<usize> {
    const T: [[f64; 7]; 7] = [
        [0.5, 1.0, 0.6, 3.0, 3.0, 2.0, 0.2],
        [0.3, 0.0, 0.2, 0.5, 4.0, 0.3, 1.0],
        [0.3, 0.3, 0.0, 2.0, 0.5, 3.0, 0.0],
        [2.0, 1.0, 0.3, 0.0, 3.0, 0.5, 0.5],
        [4.0, 0.2, 0.3, 0.8, 0.0, 2.0, 0.2],
        [0.5, 2.5, 0.5, 2.5, 1.0, 0.0, 0.2],
        [3.0, 0.0, 1.0, 0.0, 0.5, 0.5, 0.0],
    ];
    let mut p = vec![0usize];
    let mut w = vec![0.0; n_deg];
    while p.len() < bars {
        let cur = *p.last().unwrap_or(&0);
        let left = bars - p.len();
        let next = if left == 1 {
            0
        } else if left == 2 && n_deg == 7 {
            4
        } else {
            for (i, x) in w.iter_mut().enumerate() {
                *x = if n_deg == 7 {
                    T[cur][i]
                } else if i == cur {
                    0.2
                } else {
                    1.0
                };
            }
            rng.weighted(&w).unwrap_or(0)
        };
        p.push(next);
    }
    p.truncate(bars);
    p
}

/// A rhythm: onsets with durations (in 16th steps) within one bar of 16 steps.
fn rhythm(rng: &mut Rng, out: &mut Vec<(u32, u32)>) {
    out.clear();
    let mut beat = 0;
    while beat < 4 {
        let s = beat * 4;
        let r = rng.f64();
        if r < 0.15 && beat % 2 == 0 {
            out.push((s, 8)); // half note
            beat += 2;
            continue;
        }
        if r < 0.45 {
            out.push((s, 4));
        } else if r < 0.8 {
            out.push((s, 2));
            out.push((s + 2, 2));
        } else if r < 0.92 {
            out.push((s, 3));
            out.push((s + 3, 1));
        } else {
            out.push((s + 2, 2)); // syncopated: rest then eighth
        }
        beat += 1;
    }
}

/// Generate a song.
pub fn generate(p: &SongParams, seed: u64) -> Song {
    let rng = Rng::new(seed);
    let n_deg = p.scale.len();
    let prog = progression(&mut rng.fork(1), p.bars, n_deg);
    let root = 60 + p.key as i32;
    let bar_ticks = 16 * STEP;
    let mut notes = Vec::with_capacity(p.bars * 24);
    // phrase form A A' B A: motifs reused by bar position within 4-bar phrases
    let mut motifs: [Vec<(u32, u32)>; 2] = [Vec::new(), Vec::new()];
    let mut mrng = rng.fork(2);
    rhythm(&mut mrng, &mut motifs[0]);
    rhythm(&mut mrng, &mut motifs[1]);
    let mut scratch = Vec::with_capacity(16);
    let mut mel = rng.fork(3);
    let mut deg: i32 = n_deg as i32; // start an octave above root
    let lo = 0i32;
    let hi = 2 * n_deg as i32;
    const IV: [i32; 9] = [-4, -3, -2, -1, 0, 1, 2, 3, 4];
    const IW: [f64; 9] = [0.4, 0.8, 2.5, 6.0, 1.5, 6.0, 2.5, 0.8, 0.4];
    let bass_style = rng.fork(4).index(3);
    for (bar, &chord) in prog.iter().enumerate() {
        let t0 = bar as u32 * bar_ticks;
        let pos = bar % 4;
        let pattern: &[(u32, u32)] = match pos {
            0 | 1 | 3 => &motifs[0],
            _ => {
                rhythm(&mut mrng, &mut scratch);
                &scratch
            }
        };
        let chord_degs = [chord as i32, chord as i32 + 2, chord as i32 + 4];
        let last_bar = bar + 1 == prog.len();
        for (k, &(s, d)) in pattern.iter().enumerate() {
            let step = IV[mel.weighted(&IW).unwrap_or(4)];
            let mut nd = deg + step;
            if nd < lo || nd > hi {
                nd = deg - step;
            }
            // strong beats snap to the nearest chord tone
            if s % 8 == 0 {
                let mut best = nd;
                let mut bd = i32::MAX;
                for oct in -1..=2 {
                    for &c in &chord_degs {
                        let cand = c + oct * n_deg as i32;
                        if (lo..=hi).contains(&cand) && (cand - nd).abs() < bd {
                            bd = (cand - nd).abs();
                            best = cand;
                        }
                    }
                }
                nd = best;
            }
            if last_bar && k + 1 == pattern.len() {
                nd = n_deg as i32; // resolve to tonic
            }
            deg = nd.clamp(lo, hi);
            let vel = if s % 4 == 0 { 100 } else { 80 };
            notes.push(Note {
                start: t0 + s * STEP,
                dur: d * STEP - STEP / 4,
                pitch: degree_pitch(p.scale, root, deg).clamp(0, 127) as u8,
                vel,
                ch: 0,
            });
        }
        // bass
        let broot = degree_pitch(p.scale, root - 24, chord as i32);
        let fifth = degree_pitch(p.scale, root - 24, chord as i32 + 4);
        let hits: &[(u32, u32, bool)] = match bass_style {
            0 => &[(0, 8, false), (8, 8, true)],
            1 => &[(0, 4, false), (4, 4, true), (8, 4, false), (12, 4, true)],
            _ => &[
                (0, 2, false),
                (2, 2, false),
                (4, 2, true),
                (6, 2, false),
                (8, 2, false),
                (10, 2, false),
                (12, 2, true),
                (14, 2, false),
            ],
        };
        for &(s, d, f) in hits {
            notes.push(Note {
                start: t0 + s * STEP,
                dur: d * STEP - STEP / 4,
                pitch: (if f { fifth } else { broot }).clamp(0, 127) as u8,
                vel: 90,
                ch: 1,
            });
        }
        if p.drums {
            let mut drng = rng.fork(100 + bar as u64);
            for s in 0..16u32 {
                let fill = last_bar || (bar % 4 == 3 && s >= 12);
                let hit = if s % 8 == 0 {
                    Some(36) // kick
                } else if s % 8 == 4 || (fill && drng.chance(0.6)) {
                    Some(38) // snare (backbeat or fill)
                } else if s % 2 == 0 {
                    Some(42) // closed hat
                } else if drng.chance(0.15) {
                    Some(36)
                } else {
                    None
                };
                if let Some(pitch) = hit {
                    notes.push(Note {
                        start: t0 + s * STEP,
                        dur: STEP / 2,
                        pitch,
                        vel: 90,
                        ch: DRUM_CH,
                    });
                }
            }
        }
    }
    notes.sort_by_key(|n| (n.start, n.ch, n.pitch));
    Song {
        tempo: p.tempo,
        bars: p.bars,
        progression: prog,
        notes,
    }
}

fn vlq(mut v: u32, out: &mut Vec<u8>) {
    let mut buf = [0u8; 5];
    let mut i = 4;
    buf[i] = (v & 0x7f) as u8;
    v >>= 7;
    while v > 0 {
        i -= 1;
        buf[i] = (v & 0x7f) as u8 | 0x80;
        v >>= 7;
    }
    out.extend_from_slice(&buf[i..]);
}

/// Serialise a song as a Standard MIDI File, format 0.
pub fn to_midi(song: &Song) -> Vec<u8> {
    let mut ev: Vec<(u32, u8, [u8; 3])> = Vec::with_capacity(song.notes.len() * 2);
    for n in &song.notes {
        ev.push((n.start, 1, [0x90 | n.ch, n.pitch, n.vel]));
        ev.push((n.start + n.dur, 0, [0x80 | n.ch, n.pitch, 0]));
    }
    ev.sort_by_key(|e| (e.0, e.1, e.2));
    let mut trk = Vec::with_capacity(ev.len() * 4 + 32);
    let us = 60_000_000 / song.tempo.max(1);
    trk.extend_from_slice(&[
        0,
        0xFF,
        0x51,
        3,
        (us >> 16) as u8,
        (us >> 8) as u8,
        us as u8,
    ]);
    trk.extend_from_slice(&[0, 0xFF, 0x58, 4, 4, 2, 24, 8]);
    trk.extend_from_slice(&[0, 0xC0, 80, 0, 0xC1, 38]); // square lead, synth bass
    let mut t = 0;
    for (time, _, msg) in &ev {
        vlq(time - t, &mut trk);
        t = *time;
        trk.extend_from_slice(msg);
    }
    trk.extend_from_slice(&[0, 0xFF, 0x2F, 0]);
    let mut out = Vec::with_capacity(trk.len() + 22);
    out.extend_from_slice(b"MThd\0\0\0\x06\0\0\0\x01");
    out.extend_from_slice(&(TPQ as u16).to_be_bytes());
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(trk.len() as u32).to_be_bytes());
    out.extend_from_slice(&trk);
    out
}

/// Summary of a parsed MIDI file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MidiInfo {
    pub format: u16,
    pub tracks: u16,
    pub division: u16,
    pub notes: usize,
    pub length_ticks: u32,
    pub tempo_bpm: Option<f64>,
    pub problems: Vec<String>,
}

/// Parse and validate a Standard MIDI File (structure, running status,
/// end-of-track markers, balanced note on/off).
pub fn inspect_midi(b: &[u8]) -> MidiInfo {
    let mut info = MidiInfo::default();
    let be16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]));
    let be32 = |i: usize| {
        b.get(i..i + 4)
            .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    };
    if b.get(0..4) != Some(b"MThd") || be32(4) != Some(6) {
        info.problems
            .push("missing or malformed MThd header".into());
        return info;
    }
    info.format = be16(8).unwrap_or(0);
    info.tracks = be16(10).unwrap_or(0);
    info.division = be16(12).unwrap_or(0);
    if info.format > 2 {
        info.problems
            .push(format!("unknown format {}", info.format));
    }
    if info.division == 0 || info.division & 0x8000 != 0 {
        info.problems
            .push("unsupported or zero time division".into());
    }
    let mut pos = 14;
    for tn in 0..info.tracks {
        if b.get(pos..pos + 4) != Some(b"MTrk") {
            info.problems
                .push(format!("track {tn}: missing MTrk chunk"));
            return info;
        }
        let len = be32(pos + 4).unwrap_or(0) as usize;
        let end = pos + 8 + len;
        if end > b.len() {
            info.problems
                .push(format!("track {tn}: chunk length {len} exceeds file"));
            return info;
        }
        let mut i = pos + 8;
        let mut t = 0u32;
        let mut status = 0u8;
        let mut open = vec![0i32; 16 * 128];
        let mut eot = false;
        while i < end {
            let mut d = 0u32;
            while let Some(&c) = b.get(i) {
                i += 1;
                d = (d << 7) | (c & 0x7f) as u32;
                if c & 0x80 == 0 {
                    break;
                }
            }
            t += d;
            let Some(&first) = b.get(i) else { break };
            if first & 0x80 != 0 {
                status = first;
                i += 1;
            } else if status == 0 {
                info.problems
                    .push(format!("track {tn}: data byte without running status"));
                break;
            }
            match status {
                0xFF => {
                    let kind = b.get(i).copied().unwrap_or(0);
                    let l = b.get(i + 1).copied().unwrap_or(0) as usize;
                    if kind == 0x51 && l == 3 && i + 5 <= end {
                        let us =
                            ((b[i + 2] as u32) << 16) | ((b[i + 3] as u32) << 8) | b[i + 4] as u32;
                        info.tempo_bpm =
                            Some((60_000_000.0 / us.max(1) as f64 * 100.0).round() / 100.0);
                    }
                    if kind == 0x2F {
                        eot = true;
                    }
                    i += 2 + l;
                    status = 0;
                }
                0xF0 | 0xF7 => {
                    let l = b.get(i).copied().unwrap_or(0) as usize;
                    i += 1 + l;
                    status = 0;
                }
                s => {
                    let n = if matches!(s & 0xF0, 0xC0 | 0xD0) {
                        1
                    } else {
                        2
                    };
                    if i + n > end {
                        info.problems.push(format!("track {tn}: truncated event"));
                        break;
                    }
                    let ch = (s & 0x0F) as usize;
                    let (k, v) = (b[i] as usize & 0x7f, b.get(i + 1).copied().unwrap_or(0));
                    match s & 0xF0 {
                        0x90 if v > 0 => {
                            open[ch * 128 + k] += 1;
                            info.notes += 1;
                        }
                        0x80 | 0x90 => {
                            if open[ch * 128 + k] == 0 {
                                info.problems.push(format!(
                                    "track {tn}: note-off without note-on (ch {ch} key {k})"
                                ));
                            } else {
                                open[ch * 128 + k] -= 1;
                            }
                        }
                        _ => {}
                    }
                    i += n;
                }
            }
        }
        info.length_ticks = info.length_ticks.max(t);
        if !eot {
            info.problems
                .push(format!("track {tn}: missing end-of-track"));
        }
        let hanging: i32 = open.iter().sum();
        if hanging > 0 {
            info.problems
                .push(format!("track {tn}: {hanging} notes never released"));
        }
        pos = end;
    }
    info
}

/// Render to 16-bit mono WAV: square lead, triangle bass, noise drums.
pub fn to_wav(song: &Song, rate: u32) -> Vec<u8> {
    let spt = 60.0 / (song.tempo.max(1) as f64 * TPQ as f64) * rate as f64; // samples per tick
    let end = song
        .notes
        .iter()
        .map(|n| n.start + n.dur)
        .max()
        .unwrap_or(0);
    let total = ((end as f64 * spt) as usize) + rate as usize / 4;
    let mut buf = vec![0f32; total];
    let mut lfsr: u16 = 0xACE1;
    for n in &song.notes {
        let s0 = (n.start as f64 * spt) as usize;
        let len = (n.dur as f64 * spt) as usize;
        let amp = n.vel as f32 / 127.0;
        let freq = 440.0 * 2f64.powf((n.pitch as f64 - 69.0) / 12.0);
        let inc = (freq / rate as f64) as f32;
        let mut ph = 0f32;
        let attack = (rate / 200) as usize;
        let release = (rate / 40) as usize;
        let len = if n.ch == DRUM_CH {
            (rate as usize / 12).min(len * 2 + 1)
        } else {
            len
        };
        for k in 0..len {
            let Some(out) = buf.get_mut(s0 + k) else {
                break;
            };
            let env = if n.ch == DRUM_CH {
                1.0 - k as f32 / len as f32
            } else if k < attack {
                k as f32 / attack as f32
            } else if k + release > len {
                (len - k) as f32 / release as f32
            } else {
                1.0
            };
            let v = match n.ch {
                0 => {
                    if ph < 0.25 {
                        0.6
                    } else {
                        -0.2
                    }
                } // 25% pulse, roughly DC-balanced
                1 => 4.0 * (ph - 0.5).abs() - 1.0,
                _ => {
                    let bit = (lfsr ^ (lfsr >> 1)) & 1;
                    lfsr = (lfsr >> 1) | (bit << 14);
                    let noise = if lfsr & 1 == 1 { 1.0 } else { -1.0 };
                    if n.pitch == 36 {
                        // kick: falling sine-ish triangle plus a little noise
                        let f = 1.0 - k as f32 / len as f32;
                        (k as f32 * 0.02 * (0.3 + f)).sin() * 1.2 + noise * 0.05
                    } else if n.pitch == 42 {
                        noise * 0.35 * env
                    } else {
                        noise * 0.7
                    }
                }
            };
            *out += v * env * amp * 0.25;
            ph += inc;
            if ph >= 1.0 {
                ph -= 1.0;
            }
        }
    }
    let mut out = Vec::with_capacity(44 + total * 2);
    let data = (total * 2) as u32;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in buf {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32000.0) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> SongParams {
        SongParams {
            key: key("D").unwrap(),
            scale: scale("minor").unwrap(),
            bars: 8,
            tempo: 140,
            drums: true,
        }
    }

    #[test]
    fn midi_roundtrip_is_valid_and_deterministic() {
        let s = generate(&params(), 11);
        let m = to_midi(&s);
        assert_eq!(m, to_midi(&generate(&params(), 11)));
        let info = inspect_midi(&m);
        assert!(info.problems.is_empty(), "{:?}", info.problems);
        assert_eq!(info.notes, s.notes.len());
        assert_eq!(info.tempo_bpm, Some(140.0));
        assert_eq!(*s.progression.last().unwrap(), 0);
        // melody stays in key
        let sc = scale("minor").unwrap();
        for n in s.notes.iter().filter(|n| n.ch == 0) {
            let pc = (n.pitch as i32 - 2).rem_euclid(12) as u8;
            assert!(sc.contains(&pc));
        }
    }

    #[test]
    fn inspector_rejects_garbage_and_vlq_works() {
        assert!(!inspect_midi(b"MThdjunk").problems.is_empty());
        let mut v = Vec::new();
        vlq(0x0FFF_FFFF, &mut v);
        assert_eq!(v, [0xFF, 0xFF, 0xFF, 0x7F]);
        v.clear();
        vlq(0x80, &mut v);
        assert_eq!(v, [0x81, 0x00]);
        let w = to_wav(&generate(&params(), 1), 8000);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(key("Bb").unwrap(), 10);
        assert!(scale("lydian-ish").is_err());
    }
}
