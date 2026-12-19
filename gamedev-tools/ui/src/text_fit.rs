//! `ui-text-fit`: wrap localized text into widget boxes using real glyph
//! advances and flag overflow per language / font size.

use crate::common::{is_wide, is_zero_width, StringTable};
use crate::font::Font;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Glyph metrics source: either a parsed font or a JSON advance table.
#[derive(Debug, Clone, Deserialize)]
pub struct Metrics {
    pub units_per_em: u16,
    /// advance for characters not in `advances` (narrow)
    pub default_advance: u16,
    /// advance for wide (CJK) characters not in `advances`
    #[serde(default)]
    pub wide_advance: Option<u16>,
    #[serde(default)]
    pub advances: BTreeMap<String, u16>,
    /// line height as a multiple of font size
    #[serde(default = "default_line_height")]
    pub line_height: f64,
    /// Lazily built per-character advance table (see [`AdvanceTable`]); derived from
    /// the fields above, which are not modified after construction.
    #[serde(skip)]
    cache: std::sync::OnceLock<AdvanceTable>,
}

/// Advance (font units) of every BMP character, resolved exactly like the map lookup in
/// [`Metrics::char_px`]: zero-width first, then the `advances` map, then the wide /
/// default fallbacks. Replaces a string-keyed `BTreeMap` lookup per character.
#[derive(Clone)]
struct AdvanceTable {
    /// `ZERO_WIDTH` marks zero-width characters.
    bmp: Vec<u32>,
}

const ZERO_WIDTH: u32 = u32::MAX;

impl std::fmt::Debug for AdvanceTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdvanceTable")
    }
}

impl AdvanceTable {
    fn build(m: &Metrics) -> AdvanceTable {
        let fallback = |c: char| {
            if is_wide(c) {
                m.wide_advance.unwrap_or(m.units_per_em)
            } else {
                m.default_advance
            }
        };
        let mut bmp: Vec<u32> = (0..0x1_0000u32)
            .map(|u| match char::from_u32(u) {
                Some(c) if is_zero_width(c) => ZERO_WIDTH,
                Some(c) => fallback(c) as u32,
                None => 0, // surrogate code points are never chars
            })
            .collect();
        for (k, &a) in &m.advances {
            let mut it = k.chars();
            if let (Some(c), None) = (it.next(), it.next()) {
                let u = c as usize;
                if u < bmp.len() && bmp[u] != ZERO_WIDTH {
                    bmp[u] = a as u32;
                }
            }
        }
        AdvanceTable { bmp }
    }
}

fn default_line_height() -> f64 {
    1.2
}

impl Metrics {
    pub fn from_font(f: &Font) -> Metrics {
        let mut advances = BTreeMap::new();
        for (cp, g) in &f.cmap {
            if let (Some(c), Some(a)) = (char::from_u32(*cp), f.advances.get(*g as usize)) {
                advances.insert(c.to_string(), *a);
            }
        }
        let lh = (f.ascender as f64 - f.descender as f64 + f.line_gap as f64)
            / f.units_per_em.max(1) as f64;
        Metrics {
            units_per_em: f.units_per_em,
            default_advance: f.advances.first().copied().unwrap_or(f.units_per_em / 2),
            wide_advance: None,
            advances,
            line_height: if lh > 0.0 { lh } else { 1.2 },
            cache: std::sync::OnceLock::new(),
        }
    }

    /// Width of a character in pixels at `size`.
    pub fn char_px(&self, c: char, size: f64) -> f64 {
        let u = c as usize;
        if u < 0x1_0000 {
            let units = self.cache.get_or_init(|| AdvanceTable::build(self)).bmp[u];
            if units == ZERO_WIDTH {
                return 0.0;
            }
            return units as u16 as f64 * size / self.units_per_em.max(1) as f64;
        }
        if is_zero_width(c) {
            return 0.0;
        }
        let mut buf = [0u8; 4];
        let units = match self.advances.get(c.encode_utf8(&mut buf) as &str) {
            Some(a) => *a,
            None if is_wide(c) => self.wide_advance.unwrap_or(self.units_per_em),
            None => self.default_advance,
        };
        units as f64 * size / self.units_per_em.max(1) as f64
    }

    pub fn text_px(&self, s: &str, size: f64) -> f64 {
        s.chars().map(|c| self.char_px(c, size)).sum()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Widget {
    pub id: String,
    /// string-table key rendered in this widget
    pub key: String,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub font_size: Option<f64>,
    /// smallest size auto-fit may shrink to (enables auto-fit when set)
    #[serde(default)]
    pub min_font_size: Option<f64>,
    #[serde(default)]
    pub max_lines: Option<usize>,
    #[serde(default)]
    pub padding: f64,
    #[serde(default = "yes")]
    pub wrap: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct Layout {
    #[serde(default = "default_size")]
    pub default_font_size: f64,
    /// sample values substituted for `{placeholders}` (defaults to "00000")
    #[serde(default)]
    pub samples: BTreeMap<String, String>,
    pub widgets: Vec<Widget>,
}

fn default_size() -> f64 {
    16.0
}

/// Replace placeholders with sample values and strip markup tags.
pub fn prepare_text(s: &str, samples: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' => {
                let mut d = 0;
                let mut j = i;
                while j < chars.len() {
                    if chars[j] == '{' {
                        d += 1;
                    } else if chars[j] == '}' {
                        d -= 1;
                        if d == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                let inner: String = chars[i + 1..j.min(chars.len())].iter().collect();
                let name = inner.split(',').next().unwrap_or("").trim();
                out.push_str(samples.get(name).map(String::as_str).unwrap_or("00000"));
                i = j + 1;
            }
            '<' => match (i + 1..chars.len()).find(|&j| chars[j] == '>') {
                Some(j) => i = j + 1,
                None => {
                    out.push('<');
                    i += 1;
                }
            },
            '%' if i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic() => {
                out.push_str("00000");
                i += 2;
            }
            '\\' if chars.get(i + 1) == Some(&'n') => {
                out.push('\n');
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Characters after which a line may break (besides spaces): CJK allows
/// breaking between ideographs; hyphens allow breaking after them.
fn break_after(c: char) -> bool {
    is_wide(c) || c == '-' || c == '/' || c == '\u{200B}'
}

/// Greedy line breaker. Returns the lines (trailing spaces trimmed).
pub fn wrap(text: &str, max_px: f64, size: f64, m: &Metrics) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        // Split into "atoms": runs that must stay together, each with the
        // whitespace that follows it.
        let mut atoms: Vec<String> = Vec::new();
        let mut cur = String::new();
        for c in para.chars() {
            if c == ' ' {
                cur.push(c);
                atoms.push(std::mem::take(&mut cur));
            } else {
                if is_wide(c) && !cur.is_empty() && !cur.ends_with(' ') {
                    atoms.push(std::mem::take(&mut cur));
                }
                cur.push(c);
                if break_after(c) {
                    atoms.push(std::mem::take(&mut cur));
                }
            }
        }
        if !cur.is_empty() {
            atoms.push(cur);
        }
        let mut line = String::new();
        let mut line_px = 0.0;
        for atom in atoms {
            let trimmed = atom.trim_end_matches(' ');
            let w_trim = m.text_px(trimmed, size);
            if !line.is_empty() && line_px + w_trim > max_px + 1e-6 {
                lines.push(line.trim_end().to_string());
                line.clear();
                line_px = 0.0;
            }
            if line.is_empty() && w_trim > max_px + 1e-6 {
                // Word longer than the box: hard-break by character.
                for c in atom.chars() {
                    let cw = m.char_px(c, size);
                    if !line.is_empty() && line_px + cw > max_px + 1e-6 && c != ' ' {
                        lines.push(line.trim_end().to_string());
                        line.clear();
                        line_px = 0.0;
                    }
                    line.push(c);
                    line_px += cw;
                }
                continue;
            }
            line.push_str(&atom);
            line_px += m.text_px(&atom, size);
        }
        lines.push(line.trim_end().to_string());
    }
    lines
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FitResult {
    pub lang: String,
    pub widget: String,
    pub key: String,
    pub font_size: f64,
    pub lines: Vec<String>,
    pub widest_px: f64,
    pub height_px: f64,
    pub fits: bool,
    /// true if auto-fit had to shrink the font to make it fit
    pub shrunk: bool,
    pub reason: Option<String>,
}

/// Lay out one string into one widget at a fixed size.
fn layout_at(
    text: &str,
    w: &Widget,
    size: f64,
    m: &Metrics,
) -> (Vec<String>, f64, f64, Option<String>) {
    let inner_w = (w.width - 2.0 * w.padding).max(0.0);
    let inner_h = (w.height - 2.0 * w.padding).max(0.0);
    let lines = if w.wrap {
        wrap(text, inner_w, size, m)
    } else {
        text.split('\n').map(str::to_string).collect()
    };
    let widest = lines.iter().map(|l| m.text_px(l, size)).fold(0.0, f64::max);
    let height = lines.len() as f64 * size * m.line_height;
    let reason = if widest > inner_w + 0.5 {
        Some(format!("line width {widest:.1}px > {inner_w:.1}px"))
    } else if w.max_lines.map(|n| lines.len() > n).unwrap_or(false) {
        Some(format!(
            "{} lines > max {}",
            lines.len(),
            w.max_lines.unwrap_or(0)
        ))
    } else if height > inner_h + 0.5 {
        Some(format!("text height {height:.1}px > {inner_h:.1}px"))
    } else {
        None
    };
    (lines, widest, height, reason)
}

/// Fit one string into a widget, shrinking down to `min_font_size` if allowed.
pub fn fit(text: &str, lang: &str, w: &Widget, default_size: f64, m: &Metrics) -> FitResult {
    let start = w.font_size.unwrap_or(default_size);
    let min = w.min_font_size.unwrap_or(start).min(start);
    let mut size = start;
    loop {
        let (lines, widest, height, reason) = layout_at(text, w, size, m);
        let last = size - 0.5 < min;
        if reason.is_none() || last {
            return FitResult {
                lang: lang.into(),
                widget: w.id.clone(),
                key: w.key.clone(),
                font_size: size,
                fits: reason.is_none(),
                shrunk: reason.is_none() && size < start,
                lines,
                widest_px: (widest * 10.0).round() / 10.0,
                height_px: (height * 10.0).round() / 10.0,
                reason,
            };
        }
        size = (size - 0.5).max(min);
    }
}

/// Check every widget against every language table.
pub fn check_all(layout: &Layout, tables: &[(String, StringTable)], m: &Metrics) -> Vec<FitResult> {
    let mut out = Vec::new();
    for (lang, t) in tables {
        for w in &layout.widgets {
            let text = match t.get(&w.key) {
                Some(s) => prepare_text(s, &layout.samples),
                None => continue,
            };
            out.push(fit(&text, lang, w, layout.default_font_size, m));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono() -> Metrics {
        Metrics {
            units_per_em: 1000,
            default_advance: 500,
            wide_advance: Some(1000),
            advances: BTreeMap::new(),
            line_height: 1.0,
            cache: Default::default(),
        }
    }

    #[test]
    fn advance_table_matches_map_lookup() {
        let mut m = mono();
        m.advances.insert("i".into(), 240);
        m.advances.insert("日".into(), 900);
        m.advances.insert("\u{0301}".into(), 77); // zero-width wins over the map
        m.advances.insert("ab".into(), 1); // multi-char keys never match a char
        let slow = |c: char, size: f64| -> f64 {
            if is_zero_width(c) {
                return 0.0;
            }
            let units = match m.advances.get(&c.to_string()) {
                Some(a) => *a,
                None if is_wide(c) => m.wide_advance.unwrap_or(m.units_per_em),
                None => m.default_advance,
            };
            units as f64 * size / m.units_per_em.max(1) as f64
        };
        for c in [
            'a',
            'i',
            '日',
            '本',
            '\u{0301}',
            '\u{200B}',
            'é',
            '😀',
            '\u{20000}',
        ] {
            assert_eq!(
                m.char_px(c, 13.5).to_bits(),
                slow(c, 13.5).to_bits(),
                "{c:?}"
            );
        }
    }

    fn widget(width: f64, height: f64) -> Widget {
        Widget {
            id: "w".into(),
            key: "k".into(),
            width,
            height,
            font_size: Some(10.0),
            min_font_size: None,
            max_lines: None,
            padding: 0.0,
            wrap: true,
        }
    }

    #[test]
    fn wraps_words_and_cjk() {
        // 5px per latin char at size 10.
        let lines = wrap("hello big world", 50.0, 10.0, &mono());
        assert_eq!(lines, vec!["hello big", "world"]);
        // 10px per CJK char: 3 per 30px line, broken anywhere.
        let lines = wrap("日本語のテキスト", 30.0, 10.0, &mono());
        assert_eq!(lines, vec!["日本語", "のテキ", "スト"]);
        // Too-long word is hard broken.
        let lines = wrap("abcdefghij", 25.0, 10.0, &mono());
        assert_eq!(lines, vec!["abcde", "fghij"]);
    }

    #[test]
    fn overflow_and_autofit() {
        let w = widget(50.0, 10.0);
        let r = fit("hello big world", "en", &w, 16.0, &mono());
        assert!(!r.fits);
        let mut w2 = w.clone();
        w2.min_font_size = Some(6.0);
        let r2 = fit("hello big world", "en", &w2, 16.0, &mono());
        assert!(r2.fits && r2.shrunk);
        assert!(r2.font_size < 10.0);
    }

    #[test]
    fn prepares_placeholders() {
        let mut s = BTreeMap::new();
        s.insert("name".to_string(), "Alexandra".to_string());
        assert_eq!(
            prepare_text("Hi <b>{name}</b>, %d pts", &s),
            "Hi Alexandra, 00000 pts"
        );
    }
}
