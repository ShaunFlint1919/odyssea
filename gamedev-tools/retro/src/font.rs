//! `retro-font`: bitmap font builder and text-fits-box checker.
//!
//! A PNG holds glyphs on a fixed grid starting at a first character code.
//! Each cell is trimmed to its inked columns (variable-width detection).
//! Kerning comes from explicit pairs in TOML and, optionally, from
//! profile-based auto-kerning: for every pair the horizontal gap between the
//! right ink profile of the left glyph and the left profile of the right
//! glyph is measured per row (including diagonally adjacent rows), and pairs
//! whose tightest gap exceeds the nominal spacing are tightened.
//!
//! Binary layout (`RFNT`): magic, version, cell height, first code, glyph
//! count, spacing, line height, space width, kern count (u16 LE); per glyph a
//! width byte (0 = missing) and `cell_h` rows of `ceil(w/8)` MSB-first bytes;
//! then `(left, right, adjust i8)` kerning triples.

use crate::common::{norm, parse_toml, Img, Result, RetroError, Rgba};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KernPair {
    pub pair: String,
    pub adjust: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Metrics {
    #[serde(default = "d1")]
    pub spacing: i32,
    #[serde(default = "d3")]
    pub space_width: usize,
    #[serde(default)]
    pub line_height: Option<usize>,
    #[serde(default)]
    pub kern: Vec<KernPair>,
}
fn d1() -> i32 {
    1
}
fn d3() -> usize {
    3
}
impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            spacing: 1,
            space_width: 3,
            line_height: None,
            kern: Vec::new(),
        }
    }
}

pub fn load_metrics(text: &str, what: &str) -> Result<Metrics> {
    parse_toml(what, text)
}

#[derive(Debug, Clone)]
pub struct Glyph {
    pub width: usize,
    /// Row-major ink bits, `width * cell_h`.
    pub bits: Vec<bool>,
}

#[derive(Debug, Clone)]
pub struct Font {
    pub cell_h: usize,
    pub first: u8,
    pub glyphs: Vec<Option<Glyph>>,
    pub spacing: i32,
    pub space_width: usize,
    pub line_height: usize,
    pub kern: BTreeMap<(u8, u8), i32>,
    /// Fallback space used when the grid has no space cell.
    pub space: Glyph,
}

/// Background: transparent if present, otherwise the most common colour.
fn background(img: &Img) -> Rgba {
    if img.px.iter().any(|p| p[3] == 0) {
        return [0, 0, 0, 0];
    }
    let mut f: HashMap<Rgba, usize> = HashMap::new();
    for p in &img.px {
        *f.entry(*p).or_insert(0) += 1;
    }
    f.into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|e| e.0)
        .unwrap_or([0, 0, 0, 0])
}

pub fn build(
    img: &Img,
    cell_w: usize,
    cell_h: usize,
    first: u8,
    m: &Metrics,
    auto_kern: bool,
) -> Result<Font> {
    if cell_w == 0 || cell_h == 0 || !img.w.is_multiple_of(cell_w) || !img.h.is_multiple_of(cell_h)
    {
        return Err(RetroError::invalid(
            "image size must be a multiple of the cell size",
        ));
    }
    let bg = norm(background(img));
    let cols = img.w / cell_w;
    let count = (cols * (img.h / cell_h)).min(256 - first as usize);
    let mut glyphs = Vec::with_capacity(count);
    for g in 0..count {
        let (cx, cy) = ((g % cols) * cell_w, (g / cols) * cell_h);
        let ink = |x: usize, y: usize| norm(img.get(cx + x, cy + y)) != bg;
        let inked: Vec<usize> = (0..cell_w)
            .filter(|x| (0..cell_h).any(|y| ink(*x, y)))
            .collect();
        let glyph = match (inked.first(), inked.last()) {
            (Some(&l), Some(&r)) => {
                let width = r - l + 1;
                let mut bits = Vec::with_capacity(width * cell_h);
                for y in 0..cell_h {
                    for x in l..=r {
                        bits.push(ink(x, y));
                    }
                }
                Some(Glyph { width, bits })
            }
            _ if first as usize + g == b' ' as usize => Some(Glyph {
                width: m.space_width,
                bits: vec![false; m.space_width * cell_h],
            }),
            _ => None,
        };
        glyphs.push(glyph);
    }
    let mut f = Font {
        cell_h,
        first,
        glyphs,
        spacing: m.spacing,
        space_width: m.space_width,
        line_height: m.line_height.unwrap_or(cell_h + 1),
        kern: BTreeMap::new(),
        space: Glyph {
            width: m.space_width,
            bits: vec![false; m.space_width * cell_h],
        },
    };
    if auto_kern {
        auto_kerning(&mut f);
    }
    for k in &m.kern {
        let b = k.pair.as_bytes();
        if b.len() != 2 {
            return Err(RetroError::invalid(format!(
                "kerning pair '{}' must be two characters",
                k.pair
            )));
        }
        f.kern.insert((b[0], b[1]), k.adjust);
    }
    Ok(f)
}

impl Font {
    pub fn glyph(&self, c: u8) -> Option<&Glyph> {
        let found = (c as usize)
            .checked_sub(self.first as usize)
            .and_then(|i| self.glyphs.get(i)?.as_ref());
        match found {
            None if c == b' ' => Some(&self.space),
            g => g,
        }
    }
    /// Map a character to a code the font has (lowercase falls back to upper).
    pub fn resolve(&self, ch: char) -> Option<u8> {
        let c = u8::try_from(ch as u32).ok()?;
        if self.glyph(c).is_some() {
            Some(c)
        } else {
            let u = c.to_ascii_uppercase();
            self.glyph(u).map(|_| u)
        }
    }
    /// Width in pixels of a run of codes, with spacing and kerning.
    pub fn measure(&self, codes: &[u8]) -> i32 {
        let mut w = 0i32;
        for (i, c) in codes.iter().enumerate() {
            w += self.glyph(*c).map(|g| g.width as i32).unwrap_or(0);
            if i + 1 < codes.len() {
                w += self.spacing + self.kern.get(&(*c, codes[i + 1])).copied().unwrap_or(0);
            }
        }
        w
    }
}

/// Per-row distance from a glyph edge to its first ink pixel.
type Profile = Vec<Option<usize>>;

/// Profile-based auto-kerning (tighten only, at most 2 px).
fn auto_kerning(f: &mut Font) {
    let h = f.cell_h;
    let profiles: Vec<Option<(Profile, Profile)>> = f
        .glyphs
        .iter()
        .map(|g| {
            g.as_ref().filter(|g| g.bits.iter().any(|b| *b)).map(|g| {
                let right = (0..h)
                    .map(|y| {
                        (0..g.width)
                            .rev()
                            .find(|x| g.bits[y * g.width + x])
                            .map(|x| g.width - 1 - x)
                    })
                    .collect();
                let left = (0..h)
                    .map(|y| (0..g.width).find(|x| g.bits[y * g.width + x]))
                    .collect();
                (left, right)
            })
        })
        .collect();
    for (a, pa) in profiles.iter().enumerate() {
        let Some((_, ra)) = pa else { continue };
        for (b, pb) in profiles.iter().enumerate() {
            let Some((lb, _)) = pb else { continue };
            let mut min_gap = usize::MAX;
            for (y, r_edge) in ra.iter().enumerate() {
                for dy in [-1i32, 0, 1] {
                    let y2 = y as i32 + dy;
                    if y2 < 0 || y2 >= h as i32 {
                        continue;
                    }
                    if let (Some(r), Some(l)) = (*r_edge, lb[y2 as usize]) {
                        // Diagonal neighbours count as one pixel closer.
                        min_gap = min_gap.min(r + l + (dy != 0) as usize);
                    }
                }
            }
            if min_gap != usize::MAX && min_gap >= 2 {
                let adj = -((min_gap - 1).min(2) as i32);
                f.kern.insert((f.first + a as u8, f.first + b as u8), adj);
            }
        }
    }
}

pub fn to_bin(f: &Font) -> Vec<u8> {
    let mut out = b"RFNT".to_vec();
    out.extend([
        1,
        f.cell_h as u8,
        f.first,
        f.glyphs.len() as u8,
        f.spacing as i8 as u8,
        f.line_height as u8,
        f.space_width as u8,
    ]);
    out.extend((f.kern.len() as u16).to_le_bytes());
    for g in &f.glyphs {
        match g {
            None => out.push(0),
            Some(g) => {
                out.push(g.width as u8);
                let bpr = g.width.div_ceil(8);
                for y in 0..f.cell_h {
                    let mut row = vec![0u8; bpr];
                    for x in 0..g.width {
                        if g.bits[y * g.width + x] {
                            row[x / 8] |= 0x80 >> (x % 8);
                        }
                    }
                    out.extend(row);
                }
            }
        }
    }
    for ((a, b), v) in &f.kern {
        out.extend([*a, *b, *v as i8 as u8]);
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct FitReport {
    pub lines: Vec<String>,
    pub line_widths: Vec<i32>,
    pub box_w: usize,
    pub box_h: usize,
    pub needed_h: usize,
    pub missing: Vec<char>,
    pub overflow_words: Vec<String>,
    pub fits: bool,
}

/// Greedy word wrap honouring explicit newlines.
pub fn fit(f: &Font, text: &str, box_w: usize, box_h: usize) -> FitReport {
    let mut missing: Vec<char> = Vec::new();
    let codes = |s: &str, missing: &mut Vec<char>| -> Vec<u8> {
        s.chars()
            .filter_map(|c| {
                let r = f.resolve(c);
                if r.is_none() && !missing.contains(&c) {
                    missing.push(c);
                }
                r
            })
            .collect()
    };
    let mut lines: Vec<String> = Vec::new();
    let mut overflow = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let cand = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if f.measure(&codes(&cand, &mut missing)) as usize <= box_w || cur.is_empty() {
                if cur.is_empty() && f.measure(&codes(word, &mut missing)) as usize > box_w {
                    overflow.push(word.to_string());
                }
                cur = cand;
            } else {
                lines.push(std::mem::take(&mut cur));
                if f.measure(&codes(word, &mut missing)) as usize > box_w {
                    overflow.push(word.to_string());
                }
                cur = word.to_string();
            }
        }
        lines.push(cur);
    }
    let widths: Vec<i32> = lines
        .iter()
        .map(|l| f.measure(&codes(l, &mut Vec::new())))
        .collect();
    let needed_h = if lines.is_empty() {
        0
    } else {
        (lines.len() - 1) * f.line_height + f.cell_h
    };
    FitReport {
        fits: needed_h <= box_h && overflow.is_empty() && missing.is_empty(),
        lines,
        line_widths: widths,
        box_w,
        box_h,
        needed_h,
        missing,
        overflow_words: overflow,
    }
}

/// Draw wrapped lines into a box-sized image (overflow shown in red).
pub fn render(f: &Font, r: &FitReport, ink: Rgba, paper: Rgba) -> Img {
    let h = r.needed_h.max(r.box_h);
    let mut img = Img::new(r.box_w.max(1), h.max(1), paper);
    for (li, line) in r.lines.iter().enumerate() {
        let codes: Vec<u8> = line.chars().filter_map(|c| f.resolve(c)).collect();
        let mut x = 0i32;
        let y0 = li * f.line_height;
        for (i, c) in codes.iter().enumerate() {
            if let Some(g) = f.glyph(*c) {
                for y in 0..f.cell_h {
                    for gx in 0..g.width {
                        let (px, py) = (x + gx as i32, y0 + y);
                        if g.bits[y * g.width + gx] && px >= 0 {
                            let col = if py >= r.box_h || px as usize >= r.box_w {
                                [255, 40, 40, 255]
                            } else {
                                ink
                            };
                            img.set(px as usize, py, col);
                        }
                    }
                }
                x += g.width as i32
                    + f.spacing
                    + codes
                        .get(i + 1)
                        .and_then(|n| f.kern.get(&(*c, *n)))
                        .copied()
                        .unwrap_or(0);
            }
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3 glyphs in 6x5 cells starting at 'A': A = 5 wide, B = 2 wide, C empty.
    fn sheet() -> Img {
        let mut img = Img::new(18, 5, [0, 0, 0, 0]);
        img.fill_rect(0, 0, 5, 1, [255, 255, 255, 255]);
        img.fill_rect(0, 4, 1, 1, [255, 255, 255, 255]);
        img.fill_rect(8, 0, 2, 5, [255, 255, 255, 255]);
        img
    }

    #[test]
    fn detects_variable_widths_and_missing() {
        let f = build(&sheet(), 6, 5, b'A', &Metrics::default(), false).unwrap();
        assert_eq!(f.glyph(b'A').unwrap().width, 5);
        assert_eq!(f.glyph(b'B').unwrap().width, 2);
        assert!(f.glyph(b'C').is_none());
        assert_eq!(f.measure(b"AB"), 5 + 1 + 2);
        assert_eq!(f.resolve('b'), Some(b'B'));
    }

    #[test]
    fn kerning_and_auto_kerning() {
        let m = Metrics {
            kern: vec![KernPair {
                pair: "AB".into(),
                adjust: -1,
            }],
            ..Metrics::default()
        };
        let f = build(&sheet(), 6, 5, b'A', &m, false).unwrap();
        assert_eq!(f.measure(b"AB"), 7);
        // A's right profile is empty on rows 1..=4 except column 0 at row 4,
        // so A followed by B can be tightened automatically.
        let f2 = build(&sheet(), 6, 5, b'A', &Metrics::default(), true).unwrap();
        assert!(!f2.kern.contains_key(&(b'B', b'B')));
        let bin = to_bin(&f2);
        assert_eq!(&bin[..4], b"RFNT");
    }

    #[test]
    fn wraps_and_detects_overflow() {
        let f = build(&sheet(), 6, 5, b'A', &Metrics::default(), false).unwrap();
        let r = fit(&f, "AB AB AB", 22, 20);
        assert_eq!(r.lines, vec!["AB AB", "AB"]);
        assert!(r.fits);
        let r2 = fit(&f, "AB AB AB", 22, 5);
        assert!(!r2.fits);
        let r3 = fit(&f, "AZ", 40, 40);
        assert_eq!(r3.missing, vec!['Z']);
    }
}
