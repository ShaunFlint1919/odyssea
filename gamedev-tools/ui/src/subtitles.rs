//! `ui-subtitles`: SRT / WebVTT parser, validator and timing auto-fixer.

use crate::common::{display_width, grapheme_len, Issue};

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub index: usize,
    pub start: u64,
    pub end: u64,
    pub lines: Vec<String>,
    /// 1-based source line of the timing line, for messages
    pub src_line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Srt,
    Vtt,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SubError {
    #[error("line {0}: bad timestamp '{1}'")]
    Timestamp(usize, String),
    #[error("line {0}: expected 'start --> end' timing line, found '{1}'")]
    Timing(usize, String),
}

/// Parse `HH:MM:SS,mmm`, `HH:MM:SS.mmm` or `MM:SS.mmm` into milliseconds.
pub fn parse_time(s: &str) -> Option<u64> {
    let s = s.trim();
    let (hms, ms) = s.rsplit_once([',', '.'])?;
    if ms.len() != 3 || !ms.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let parts: Vec<&str> = hms.split(':').collect();
    let nums: Option<Vec<u64>> = parts
        .iter()
        .map(|p| {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                None
            } else {
                p.parse().ok()
            }
        })
        .collect();
    let nums = nums?;
    let (h, m, sec) = match nums.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => (0, *m, *s),
        _ => return None,
    };
    if m >= 60 || sec >= 60 {
        return None;
    }
    Some(((h * 60 + m) * 60 + sec) * 1000 + ms.parse::<u64>().ok()?)
}

pub fn format_time(ms: u64, fmt: Format) -> String {
    let (h, m, s, f) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let sep = if fmt == Format::Srt { ',' } else { '.' };
    format!("{h:02}:{m:02}:{s:02}{sep}{f:03}")
}

/// Parse SRT or VTT text (format autodetected from the `WEBVTT` header).
pub fn parse(text: &str) -> Result<(Format, Vec<Cue>), SubError> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let fmt = if text.trim_start().starts_with("WEBVTT") {
        Format::Vtt
    } else {
        Format::Srt
    };
    let mut cues = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    let mut n = 0;
    while i < lines.len() {
        let l = lines[i].trim();
        if l.is_empty() {
            i += 1;
            continue;
        }
        if fmt == Format::Vtt
            && (l.starts_with("WEBVTT")
                || l.starts_with("NOTE")
                || l.starts_with("STYLE")
                || l.starts_with("REGION"))
        {
            // skip block
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        }
        // Optional identifier line before the timing line.
        let timing_idx = if l.contains("-->") { i } else { i + 1 };
        let timing = lines.get(timing_idx).copied().unwrap_or("");
        let Some((a, b)) = timing.split_once("-->") else {
            return Err(SubError::Timing(timing_idx + 1, timing.to_string()));
        };
        let b = b.split_whitespace().next().unwrap_or(""); // drop VTT cue settings
        let start = parse_time(a)
            .ok_or_else(|| SubError::Timestamp(timing_idx + 1, a.trim().to_string()))?;
        let end =
            parse_time(b).ok_or_else(|| SubError::Timestamp(timing_idx + 1, b.to_string()))?;
        let mut j = timing_idx + 1;
        let mut body = Vec::new();
        while j < lines.len() && !lines[j].trim().is_empty() {
            body.push(lines[j].trim_end().to_string());
            j += 1;
        }
        n += 1;
        cues.push(Cue {
            index: n,
            start,
            end,
            lines: body,
            src_line: timing_idx + 1,
        });
        i = j;
    }
    Ok((fmt, cues))
}

pub fn write(cues: &[Cue], fmt: Format) -> String {
    let mut out = String::new();
    if fmt == Format::Vtt {
        out.push_str("WEBVTT\n\n");
    }
    for (i, c) in cues.iter().enumerate() {
        if fmt == Format::Srt {
            out.push_str(&format!("{}\n", i + 1));
        }
        out.push_str(&format!(
            "{} --> {}\n",
            format_time(c.start, fmt),
            format_time(c.end, fmt)
        ));
        for l in &c.lines {
            out.push_str(l);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// Remove markup like `<i>`, `{\an8}` and VTT voice tags for counting.
pub fn strip_markup(s: &str) -> String {
    let mut out = String::new();
    let mut depth_angle = false;
    let mut depth_curly = false;
    for c in s.chars() {
        match c {
            '<' => depth_angle = true,
            '>' if depth_angle => depth_angle = false,
            '{' if s.contains("{\\") => depth_curly = true,
            '}' if depth_curly => depth_curly = false,
            _ if depth_angle || depth_curly => {}
            _ => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Rules {
    pub max_cps: f64,
    pub max_lines: usize,
    /// maximum line width in columns (CJK characters count as 2)
    pub max_line_width: usize,
    pub min_duration_ms: u64,
    pub max_duration_ms: u64,
    pub min_gap_ms: u64,
    /// how far `autofix` may delay a cue to give the previous one reading time
    pub max_shift_ms: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            max_cps: 17.0,
            max_lines: 2,
            max_line_width: 42,
            min_duration_ms: 833,
            max_duration_ms: 7000,
            min_gap_ms: 83,
            max_shift_ms: 500,
        }
    }
}

pub fn cps(c: &Cue) -> f64 {
    let chars: usize = c.lines.iter().map(|l| grapheme_len(&strip_markup(l))).sum();
    let dur = c.end.saturating_sub(c.start).max(1) as f64 / 1000.0;
    chars as f64 / dur
}

pub fn validate(cues: &[Cue], r: &Rules) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (k, c) in cues.iter().enumerate() {
        let loc = format!("cue {} (line {})", c.index, c.src_line);
        if c.end <= c.start {
            issues.push(Issue::error(
                "negative-duration",
                &loc,
                "end time is not after start time",
            ));
            continue;
        }
        let text: Vec<String> = c.lines.iter().map(|l| strip_markup(l)).collect();
        if text.iter().all(|l| l.trim().is_empty()) {
            issues.push(Issue::error("empty", &loc, "cue has no text"));
        }
        let dur = c.end - c.start;
        if dur < r.min_duration_ms {
            issues.push(Issue::error(
                "too-short",
                &loc,
                format!("duration {dur} ms < {} ms", r.min_duration_ms),
            ));
        }
        if dur > r.max_duration_ms {
            issues.push(Issue::warning(
                "too-long",
                &loc,
                format!("duration {dur} ms > {} ms", r.max_duration_ms),
            ));
        }
        if c.lines.len() > r.max_lines {
            issues.push(Issue::error(
                "lines",
                &loc,
                format!("{} lines > {}", c.lines.len(), r.max_lines),
            ));
        }
        for l in &text {
            let w = display_width(l);
            if w > r.max_line_width {
                issues.push(Issue::error(
                    "line-width",
                    &loc,
                    format!("line width {w} > {}: \"{l}\"", r.max_line_width),
                ));
            }
        }
        let rate = cps(c);
        if rate > r.max_cps {
            issues.push(Issue::error(
                "reading-speed",
                &loc,
                format!("{rate:.1} chars/s > {}", r.max_cps),
            ));
        }
        if let Some(next) = cues.get(k + 1) {
            if next.start < c.start {
                issues.push(Issue::error(
                    "order",
                    &loc,
                    format!("cue {} starts before this cue", next.index),
                ));
            } else if next.start < c.end {
                issues.push(Issue::error(
                    "overlap",
                    &loc,
                    format!("overlaps cue {} by {} ms", next.index, c.end - next.start),
                ));
            } else if next.start - c.end < r.min_gap_ms && next.start > c.end {
                issues.push(Issue::warning(
                    "gap",
                    &loc,
                    format!(
                        "gap to cue {} is {} ms < {} ms",
                        next.index,
                        next.start - c.end,
                        r.min_gap_ms
                    ),
                ));
            }
        }
    }
    issues
}

/// Repair timing: drop empty cues, sort, repair inverted times, extend short
/// or too-fast cues toward the duration their text needs, and resolve
/// overlaps / tiny gaps. A cue is trimmed to end `min_gap` before the next
/// one when that keeps it at least `min_duration` long; otherwise the next
/// cue is pushed later (keeping its length). Returns the number of edits.
pub fn autofix(cues: &mut Vec<Cue>, r: &Rules) -> usize {
    let before: Vec<Cue> = cues.clone();
    cues.retain(|c| c.lines.iter().any(|l| !strip_markup(l).trim().is_empty()));
    cues.sort_by_key(|c| (c.start, c.end));
    for k in 0..cues.len() {
        let (head, tail) = cues.split_at_mut(k + 1);
        let c = &mut head[k];
        if c.end <= c.start {
            c.end = c.start;
        }
        let chars: usize = c.lines.iter().map(|l| grapheme_len(&strip_markup(l))).sum();
        let need_cps = ((chars as f64 / r.max_cps) * 1000.0).ceil() as u64;
        let want = need_cps.max(r.min_duration_ms).min(r.max_duration_ms);
        if c.end - c.start < want {
            c.end = c.start + want;
        }
        if let Some(next) = tail.first_mut() {
            // Prefer readability: delay the next cue by up to `max_shift_ms`.
            let overrun = (c.end + r.min_gap_ms).saturating_sub(next.start);
            if overrun > 0 && c.start < next.start {
                let shift = overrun.min(r.max_shift_ms);
                next.start += shift;
                next.end += shift;
            }
            if c.end + r.min_gap_ms > next.start {
                if next.start >= c.start + r.min_duration_ms + r.min_gap_ms {
                    c.end = next.start - r.min_gap_ms;
                } else {
                    c.end = c.start + r.min_duration_ms;
                    let len = next.end.saturating_sub(next.start);
                    next.start = c.end + r.min_gap_ms;
                    next.end = next.start + len;
                }
            }
        }
    }
    for (i, c) in cues.iter_mut().enumerate() {
        c.index = i + 1;
    }
    before.len().abs_diff(cues.len())
        + cues
            .iter()
            .filter(|c| {
                !before
                    .iter()
                    .any(|b| b.start == c.start && b.end == c.end && b.lines == c.lines)
            })
            .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "1\n00:00:01,000 --> 00:00:03,000\nHello there.\n\n2\n00:00:02,500 --> 00:00:03,000\n<i>This line is way too fast to read for anyone</i>\n\n";

    #[test]
    fn parses_and_validates() {
        let (fmt, cues) = parse(SRT).unwrap();
        assert_eq!(fmt, Format::Srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start, 1000);
        let issues = validate(&cues, &Rules::default());
        let codes: Vec<_> = issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"overlap"));
        assert!(codes.contains(&"too-short"));
        assert!(codes.contains(&"reading-speed"));
    }

    #[test]
    fn vtt_and_timestamps() {
        let vtt =
            "WEBVTT\n\nNOTE comment\n\nintro\n00:01.000 --> 00:03.500 align:start\n日本語の字幕\n";
        let (fmt, cues) = parse(vtt).unwrap();
        assert_eq!(fmt, Format::Vtt);
        assert_eq!(cues[0].end, 3500);
        assert_eq!(parse_time("01:02:03,004"), Some(3_723_004));
        assert_eq!(parse_time("00:61:00,000"), None);
        assert!(parse("1\n00:00:01,000 -> 00:00:02,000\nx\n").is_err());
        assert_eq!(format_time(3_723_004, Format::Vtt), "01:02:03.004");
    }

    #[test]
    fn autofix_resolves_timing() {
        let (_, mut cues) = parse(SRT).unwrap();
        let rules = Rules::default();
        let n = autofix(&mut cues, &rules);
        assert!(n > 0);
        let issues = validate(&cues, &rules);
        assert!(
            !issues
                .iter()
                .any(|i| i.code == "overlap" || i.code == "too-short"),
            "{issues:?}"
        );
        // inverted and colliding cues are repaired without panicking
        let (_, mut bad) =
            parse("1\n00:00:05,000 --> 00:00:04,000\nA\n\n2\n00:00:05,100 --> 00:00:05,200\nB\n")
                .unwrap();
        autofix(&mut bad, &rules);
        assert!(validate(&bad, &rules)
            .iter()
            .all(|i| i.code != "overlap" && i.code != "negative-duration"));
        // round-trip
        let (_, again) = parse(&write(&cues, Format::Srt)).unwrap();
        assert_eq!(again, cues);
    }
}
