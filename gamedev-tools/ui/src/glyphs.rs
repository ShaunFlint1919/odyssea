//! `ui-glyphs`: report characters used by string tables that a font (or a
//! fallback chain of fonts) does not cover.

use crate::common::{StringTable, UiError};
use crate::font::Font;
use std::collections::{BTreeMap, BTreeSet};

/// Characters that never need a glyph (controls, bidi marks, joiners).
pub fn is_ignorable(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFE00..=0xFE0F | 0xFEFF)
}

/// Unique characters used by a set of tables, with the first keys using each.
pub fn collect_chars(tables: &[(String, StringTable)]) -> BTreeMap<char, Vec<String>> {
    let mut out: BTreeMap<char, Vec<String>> = BTreeMap::new();
    for (name, t) in tables {
        for (k, v) in t {
            // "name:key" is only needed while a char still has < 3 locations: build it
            // lazily, once per string, instead of once per character.
            let mut loc: Option<String> = None;
            for c in v.chars() {
                if is_ignorable(c) {
                    continue;
                }
                let e = out.entry(c).or_default();
                if e.len() < 3 {
                    let loc = loc.get_or_insert_with(|| format!("{name}:{k}"));
                    if !e.contains(loc) {
                        e.push(loc.clone());
                    }
                }
            }
        }
    }
    out
}

#[derive(Debug, serde::Serialize, PartialEq)]
pub struct Missing {
    pub ch: String,
    pub codepoint: String,
    pub block: &'static str,
    pub used_in: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct CoverageReport {
    pub fonts: Vec<String>,
    pub chars_used: usize,
    /// how many used chars each font in the chain resolved (first match wins)
    pub resolved_by: BTreeMap<String, usize>,
    pub missing: Vec<Missing>,
}

/// Rough Unicode block name for a character (for readable reports).
pub fn block_name(c: char) -> &'static str {
    match c as u32 {
        0x0000..=0x007F => "Basic Latin",
        0x0080..=0x00FF => "Latin-1 Supplement",
        0x0100..=0x024F => "Latin Extended",
        0x0370..=0x03FF => "Greek",
        0x0400..=0x04FF => "Cyrillic",
        0x0590..=0x05FF => "Hebrew",
        0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => "Arabic",
        0x0900..=0x097F => "Devanagari",
        0x0E00..=0x0E7F => "Thai",
        0x1E00..=0x1EFF => "Latin Extended Additional",
        0x2000..=0x206F => "General Punctuation",
        0x20A0..=0x20CF => "Currency Symbols",
        0x2100..=0x214F => "Letterlike Symbols",
        0x2190..=0x21FF => "Arrows",
        0x2500..=0x27BF => "Symbols / Dingbats",
        0x3000..=0x303F => "CJK Symbols and Punctuation",
        0x3040..=0x309F => "Hiragana",
        0x30A0..=0x30FF => "Katakana",
        0x3400..=0x4DBF | 0x4E00..=0x9FFF => "CJK Unified Ideographs",
        0xAC00..=0xD7AF => "Hangul Syllables",
        0xFF00..=0xFFEF => "Halfwidth and Fullwidth Forms",
        0x1F000..=0x1FAFF => "Emoji / Pictographs",
        _ => "Other",
    }
}

/// Check coverage of `chars` against a fallback chain of fonts.
pub fn check_coverage(
    chars: &BTreeMap<char, Vec<String>>,
    fonts: &[(String, Font)],
) -> CoverageReport {
    let mut resolved_by: BTreeMap<String, usize> =
        fonts.iter().map(|(n, _)| (n.clone(), 0)).collect();
    let mut missing = Vec::new();
    for (c, used) in chars {
        // Whitespace other than the plain space is usually synthesized by engines.
        if c.is_whitespace() && *c != ' ' {
            continue;
        }
        match fonts.iter().find(|(_, f)| f.has_char(*c)) {
            Some((n, _)) => *resolved_by.entry(n.clone()).or_default() += 1,
            None => missing.push(Missing {
                ch: c.to_string(),
                codepoint: format!("U+{:04X}", *c as u32),
                block: block_name(*c),
                used_in: used.clone(),
            }),
        }
    }
    CoverageReport {
        fonts: fonts.iter().map(|(n, _)| n.clone()).collect(),
        chars_used: chars.len(),
        resolved_by,
        missing,
    }
}

/// Parse a character list file for `--charset` style input: every non-ignorable
/// character, plus `U+XXXX` and `U+XXXX-YYYY` tokens.
pub fn parse_charset(text: &str) -> Result<BTreeSet<char>, UiError> {
    let mut out = BTreeSet::new();
    for tok in text.split_whitespace() {
        if let Some(hex) = tok.strip_prefix("U+").or_else(|| tok.strip_prefix("u+")) {
            let (a, b) = hex.split_once('-').unwrap_or((hex, hex));
            let p = |s: &str| {
                u32::from_str_radix(s.trim_start_matches("U+"), 16)
                    .map_err(|_| UiError::Invalid(format!("bad codepoint token '{tok}'")))
            };
            let (a, b) = (p(a)?, p(b)?);
            for cp in a..=b {
                if let Some(c) = char::from_u32(cp) {
                    out.insert(c);
                }
            }
        } else {
            out.extend(tok.chars().filter(|c| !is_ignorable(*c)));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::synth_font;

    #[test]
    fn finds_missing_with_fallback() {
        let latin = Font::parse(&synth_font(&[('H', 600), ('i', 300), (' ', 250)], 1000)).unwrap();
        let cjk = Font::parse(&synth_font(&[('日', 1000)], 1000)).unwrap();
        let mut t = StringTable::new();
        t.insert("greet".into(), "Hi 日本\u{200F}".into());
        let chars = collect_chars(&[("ja".into(), t)]);
        let rep = check_coverage(&chars, &[("latin".into(), latin), ("cjk".into(), cjk)]);
        assert_eq!(rep.missing.len(), 1);
        assert_eq!(rep.missing[0].ch, "本");
        assert_eq!(rep.missing[0].block, "CJK Unified Ideographs");
        assert_eq!(rep.resolved_by["latin"], 3);
        assert_eq!(rep.resolved_by["cjk"], 1);
    }

    #[test]
    fn charset_tokens() {
        let s = parse_charset("abc U+00E9 U+0041-0043").unwrap();
        assert!(s.contains(&'é') && s.contains(&'B') && s.contains(&'a'));
        assert_eq!(s.len(), 7);
        assert!(parse_charset("U+ZZZZ").is_err());
    }
}
