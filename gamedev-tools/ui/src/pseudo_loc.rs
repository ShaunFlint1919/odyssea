//! `ui-pseudo-loc`: pseudo-localization of string tables, plus detection of
//! hard-coded (non-pseudo-localized) text in captured UI text dumps.

use crate::common::{grapheme_len, StringTable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
pub enum Mode {
    /// Accented Latin letters, padding and brackets.
    Accent,
    /// Accents plus right-to-left override, simulating an RTL language layout.
    Rtl,
    /// Only brackets and padding (keeps text readable).
    Bracket,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    /// Extra length as a percentage of the visible source text (e.g. 40).
    pub expansion: u32,
    pub open: String,
    pub close: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            mode: Mode::Accent,
            expansion: 40,
            open: "⟦".into(),
            close: "⟧".into(),
        }
    }
}

const RLO: char = '\u{202E}';
const PDF: char = '\u{202C}';

fn accent(c: char) -> char {
    const FROM: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const TO: &str = "àƀçđéƒğĥîĵķĺɱñöþǫŕšţûṽŵẋýžÀƁÇĐÉƑĞĤÎĴĶĹṀÑÖÞǪŔŠŢÛṼŴẊÝŽ";
    match FROM.chars().position(|f| f == c) {
        Some(i) => TO.chars().nth(i).unwrap_or(c),
        None => c,
    }
}

/// A run of text: either translatable or a protected token.
#[derive(Debug, PartialEq)]
pub enum Segment {
    Text(String),
    Token(String),
}

/// Split a string into text and protected tokens (`{..}` incl. nested ICU,
/// printf specifiers, `<tags>`, `\n` escapes, `&entities;`).
pub fn segment(s: &str) -> Vec<Segment> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    let flush = |text: &mut String, out: &mut Vec<Segment>| {
        if !text.is_empty() {
            out.push(Segment::Text(std::mem::take(text)));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        let end = match c {
            '{' => {
                let mut d = 0i32;
                let mut j = i;
                let mut found = None;
                while j < chars.len() {
                    if chars[j] == '{' {
                        d += 1;
                    } else if chars[j] == '}' {
                        d -= 1;
                        if d == 0 {
                            found = Some(j);
                            break;
                        }
                    }
                    j += 1;
                }
                found
            }
            '<' => (i + 1..chars.len())
                .take_while(|&j| chars[j] != '<')
                .find(|&j| chars[j] == '>'),
            '%' => {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_digit() || "$.-+ #".contains(chars[j]))
                {
                    j += 1;
                }
                if j < chars.len() && "dsifuxXeEgGc@%".contains(chars[j]) {
                    Some(j)
                } else {
                    None
                }
            }
            '\\' if i + 1 < chars.len() => Some(i + 1),
            '&' => (i + 1..chars.len().min(i + 10))
                .take_while(|&j| {
                    chars[j].is_ascii_alphanumeric() || chars[j] == ';' || chars[j] == '#'
                })
                .find(|&j| chars[j] == ';'),
            _ => None,
        };
        match end {
            Some(e) => {
                flush(&mut text, &mut out);
                out.push(Segment::Token(chars[i..=e].iter().collect()));
                i = e + 1;
            }
            None => {
                text.push(c);
                i += 1;
            }
        }
    }
    flush(&mut text, &mut out);
    out
}

/// Pseudo-localize one string.
pub fn pseudo(s: &str, cfg: &Config) -> String {
    let segs = segment(s);
    let visible: usize = segs
        .iter()
        .map(|g| match g {
            Segment::Text(t) => grapheme_len(t),
            Segment::Token(_) => 0,
        })
        .sum();
    let mut body = String::new();
    for g in &segs {
        match g {
            Segment::Token(t) => body.push_str(t),
            Segment::Text(t) => {
                for c in t.chars() {
                    body.push(if cfg.mode == Mode::Bracket {
                        c
                    } else {
                        accent(c)
                    });
                }
            }
        }
    }
    // Padding: ceil(visible * expansion / 100), at least 1 for non-empty text.
    let pad_len = if visible == 0 {
        0
    } else {
        ((visible as u64 * cfg.expansion as u64).div_ceil(100)).max(1) as usize
    };
    let filler: Vec<char> = "·~".chars().collect();
    let pad: String = (0..pad_len).map(|i| filler[i % filler.len()]).collect();
    let mut out = String::new();
    if cfg.mode == Mode::Rtl {
        out.push(RLO);
    }
    out.push_str(&cfg.open);
    out.push_str(&body);
    if !pad.is_empty() {
        out.push(' ');
        out.push_str(&pad);
    }
    out.push_str(&cfg.close);
    if cfg.mode == Mode::Rtl {
        out.push(PDF);
    }
    out
}

pub fn pseudo_table(t: &StringTable, cfg: &Config) -> StringTable {
    t.iter().map(|(k, v)| (k.clone(), pseudo(v, cfg))).collect()
}

/// A line of captured UI text that was not pseudo-localized, i.e. likely
/// hard-coded in the game rather than coming from the string table.
#[derive(Debug, serde::Serialize, PartialEq)]
pub struct Leak {
    pub line: usize,
    pub text: String,
    pub reason: String,
}

/// Scan a capture (one UI text element per line) for text outside the
/// pseudo-localization brackets. Lines that are empty or contain only
/// digits/punctuation are ignored. Text that was concatenated in code shows
/// up as letters outside the bracket pair.
pub fn detect_leaks(capture: &str, cfg: &Config) -> Vec<Leak> {
    let mut out = Vec::new();
    for (n, raw) in capture.lines().enumerate() {
        let line: String = raw.chars().filter(|c| *c != RLO && *c != PDF).collect();
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Remove every bracketed region and see what letters remain.
        let mut rest = String::new();
        let mut depth = 0usize;
        let mut idx = 0;
        let bytes = line;
        let mut truncated = false;
        while idx < bytes.len() {
            let tail = &bytes[idx..];
            if tail.starts_with(cfg.open.as_str()) {
                depth += 1;
                idx += cfg.open.len();
            } else if tail.starts_with(cfg.close.as_str()) {
                depth = depth.saturating_sub(1);
                idx += cfg.close.len();
            } else {
                let c = tail.chars().next().unwrap_or(' ');
                if depth == 0 {
                    rest.push(c);
                }
                idx += c.len_utf8();
            }
        }
        if depth > 0 {
            truncated = true;
        }
        let letters = rest.chars().filter(|c| c.is_alphabetic()).count();
        if letters > 0 {
            out.push(Leak {
                line: n + 1,
                text: line.to_string(),
                reason: if line.contains(cfg.open.as_str()) {
                    format!("text outside pseudo brackets: \"{}\"", rest.trim())
                } else {
                    "not pseudo-localized (hard-coded string?)".into()
                },
            });
        } else if truncated {
            out.push(Leak {
                line: n + 1,
                text: line.to_string(),
                reason: "closing bracket missing (text truncated?)".into(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_placeholders_and_expands() {
        let cfg = Config::default();
        let out = pseudo("Hello {name}, %d <b>items</b>", &cfg);
        assert!(out.contains("{name}"));
        assert!(out.contains("%d"));
        assert!(out.contains("<b>"));
        assert!(out.contains("Ĥéĺĺö"));
        assert!(out.starts_with('⟦') && out.ends_with('⟧'));
        assert!(grapheme_len(&out) > grapheme_len("Hello {name}, %d <b>items</b>"));
        let icu = pseudo("{n, plural, one {# day} other {# days}}", &cfg);
        assert!(icu.contains("{n, plural, one {# day} other {# days}}"));
    }

    #[test]
    fn rtl_mode_wraps() {
        let cfg = Config {
            mode: Mode::Rtl,
            ..Config::default()
        };
        let out = pseudo("Play", &cfg);
        assert!(out.starts_with(RLO) && out.ends_with(PDF));
    }

    #[test]
    fn detects_leaks() {
        let cfg = Config::default();
        let cap = "⟦Ƥĺàý ·~⟧\nOptions\n⟦Šçöŕé ·⟧: 120\nLevel ⟦Ŝţàŕţ⟧\n⟦Ťŕûñçàţ\n";
        let leaks = detect_leaks(cap, &cfg);
        let lines: Vec<_> = leaks.iter().map(|l| l.line).collect();
        assert_eq!(lines, vec![2, 4, 5]);
    }
}
