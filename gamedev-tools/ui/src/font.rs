//! Minimal TrueType/OpenType reader (no external crates): table directory,
//! `head`, `maxp`, `hhea`, `hmtx` and `cmap` formats 0, 4, 6 and 12.
//! Also a tiny font *writer* used to synthesize test fonts.

use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum FontError {
    #[error("font data truncated at offset {0}")]
    Truncated(usize),
    #[error("not a TrueType/OpenType font (tag {0:#010x})")]
    BadMagic(u32),
    #[error("required table '{0}' missing")]
    MissingTable(&'static str),
    #[error("no usable Unicode cmap subtable")]
    NoUnicodeCmap,
}

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn u8(&self, o: usize) -> Result<u8, FontError> {
        self.0.get(o).copied().ok_or(FontError::Truncated(o))
    }
    fn u16(&self, o: usize) -> Result<u16, FontError> {
        Ok(u16::from_be_bytes([self.u8(o)?, self.u8(o + 1)?]))
    }
    fn i16(&self, o: usize) -> Result<i16, FontError> {
        Ok(self.u16(o)? as i16)
    }
    fn u32(&self, o: usize) -> Result<u32, FontError> {
        Ok(u32::from_be_bytes([
            self.u8(o)?,
            self.u8(o + 1)?,
            self.u8(o + 2)?,
            self.u8(o + 3)?,
        ]))
    }
}

/// Parsed font metrics and character map.
#[derive(Debug, Clone)]
pub struct Font {
    pub units_per_em: u16,
    pub num_glyphs: u16,
    /// codepoint -> glyph id (glyph 0 = .notdef entries are omitted)
    pub cmap: BTreeMap<u32, u16>,
    /// advance width per glyph id, in font units
    pub advances: Vec<u16>,
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
}

impl Font {
    pub fn parse(data: &[u8]) -> Result<Font, FontError> {
        let r = R(data);
        let magic = r.u32(0)?;
        if !matches!(magic, 0x0001_0000 | 0x4F54_544F | 0x7472_7565) {
            return Err(FontError::BadMagic(magic));
        }
        let num_tables = r.u16(4)? as usize;
        let mut tables = BTreeMap::new();
        for i in 0..num_tables {
            let rec = 12 + 16 * i;
            let tag = r.u32(rec)?;
            let off = r.u32(rec + 8)? as usize;
            let len = r.u32(rec + 12)? as usize;
            tables.insert(tag.to_be_bytes(), (off, len));
        }
        let get = |t: &'static str| -> Result<usize, FontError> {
            let key: [u8; 4] = t.as_bytes().try_into().unwrap_or([0; 4]);
            tables
                .get(&key)
                .map(|(o, _)| *o)
                .ok_or(FontError::MissingTable(t))
        };
        let head = get("head")?;
        let units_per_em = r.u16(head + 18)?;
        let num_glyphs = r.u16(get("maxp")? + 4)?;
        let cmap = parse_cmap(&r, get("cmap")?)?;
        let (mut advances, mut ascender, mut descender, mut line_gap) = (
            Vec::new(),
            units_per_em as i16 * 4 / 5,
            -(units_per_em as i16) / 5,
            0,
        );
        if let (Ok(hhea), Ok(hmtx)) = (get("hhea"), get("hmtx")) {
            ascender = r.i16(hhea + 4)?;
            descender = r.i16(hhea + 6)?;
            line_gap = r.i16(hhea + 8)?;
            let n_hm = r.u16(hhea + 34)? as usize;
            let mut last = 0;
            for g in 0..num_glyphs as usize {
                if g < n_hm {
                    last = r.u16(hmtx + 4 * g)?;
                }
                advances.push(last);
            }
        }
        Ok(Font {
            units_per_em,
            num_glyphs,
            cmap,
            advances,
            ascender,
            descender,
            line_gap,
        })
    }

    pub fn has_char(&self, c: char) -> bool {
        self.cmap.contains_key(&(c as u32))
    }

    /// Advance of a character in font units (None if unmapped or no hmtx).
    pub fn advance(&self, c: char) -> Option<u16> {
        let g = *self.cmap.get(&(c as u32))?;
        self.advances.get(g as usize).copied()
    }
}

fn parse_cmap(r: &R, cmap: usize) -> Result<BTreeMap<u32, u16>, FontError> {
    let n = r.u16(cmap + 2)? as usize;
    // Pick the best subtable: full-repertoire (3,10)/(0,4..6) beats BMP (3,1)/(0,*).
    let mut best: Option<(u8, usize)> = None;
    for i in 0..n {
        let rec = cmap + 4 + 8 * i;
        let pid = r.u16(rec)?;
        let eid = r.u16(rec + 2)?;
        let off = r.u32(rec + 4)? as usize;
        let score = match (pid, eid) {
            (3, 10) | (0, 4) | (0, 6) => 3,
            (3, 1) | (0, _) => 2,
            (3, 0) => 1,
            _ => 0,
        };
        if score > 0 && best.map(|b| score > b.0).unwrap_or(true) {
            best = Some((score, cmap + off));
        }
    }
    let (_, st) = best.ok_or(FontError::NoUnicodeCmap)?;
    let mut map = BTreeMap::new();
    match r.u16(st)? {
        0 => {
            for c in 0..256usize {
                let g = r.u8(st + 6 + c)? as u16;
                if g != 0 {
                    map.insert(c as u32, g);
                }
            }
        }
        4 => {
            let segx2 = r.u16(st + 6)? as usize;
            let ends = st + 14;
            let starts = ends + segx2 + 2;
            let deltas = starts + segx2;
            let ranges = deltas + segx2;
            for s in 0..segx2 / 2 {
                let end = r.u16(ends + 2 * s)? as u32;
                let start = r.u16(starts + 2 * s)? as u32;
                let delta = r.u16(deltas + 2 * s)?;
                let ro = r.u16(ranges + 2 * s)? as usize;
                if start > end {
                    continue;
                }
                for c in start..=end {
                    if c == 0xFFFF {
                        continue;
                    }
                    let g = if ro == 0 {
                        (c as u16).wrapping_add(delta)
                    } else {
                        let addr = ranges + 2 * s + ro + 2 * (c - start) as usize;
                        let g = r.u16(addr)?;
                        if g == 0 {
                            0
                        } else {
                            g.wrapping_add(delta)
                        }
                    };
                    if g != 0 {
                        map.insert(c, g);
                    }
                }
            }
        }
        6 => {
            let first = r.u16(st + 6)? as u32;
            let count = r.u16(st + 8)? as usize;
            for i in 0..count {
                let g = r.u16(st + 10 + 2 * i)?;
                if g != 0 {
                    map.insert(first + i as u32, g);
                }
            }
        }
        12 => {
            let groups = r.u32(st + 12)? as usize;
            for i in 0..groups {
                let gr = st + 16 + 12 * i;
                let s = r.u32(gr)?;
                let e = r.u32(gr + 4)?;
                let g0 = r.u32(gr + 8)?;
                if e < s || e - s > 0x10_FFFF {
                    continue;
                }
                for c in s..=e {
                    let g = g0 + (c - s);
                    if g != 0 && g <= u16::MAX as u32 {
                        map.insert(c, g as u16);
                    }
                }
            }
        }
        _ => return Err(FontError::NoUnicodeCmap),
    }
    Ok(map)
}

/// Build a minimal valid sfnt (head, hhea, maxp, hmtx, cmap format 12) that
/// maps `chars` to glyphs 1..=n with the given advances. Glyph 0 is .notdef.
/// No outlines are included: the result is meant for coverage/metrics tests.
pub fn synth_font(chars: &[(char, u16)], units_per_em: u16) -> Vec<u8> {
    let mut chars: Vec<(char, u16)> = chars.to_vec();
    chars.sort();
    chars.dedup_by_key(|c| c.0);
    let num_glyphs = chars.len() as u16 + 1;
    let be16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
    let be32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_be_bytes());

    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&units_per_em.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&((units_per_em as i16 * 4 / 5) as u16).to_be_bytes());
    hhea[6..8].copy_from_slice(&((-(units_per_em as i16) / 5) as u16).to_be_bytes());
    hhea[34..36].copy_from_slice(&num_glyphs.to_be_bytes());

    let mut maxp = Vec::new();
    be32(&mut maxp, 0x0000_5000);
    be16(&mut maxp, num_glyphs);

    let mut hmtx = Vec::new();
    be16(&mut hmtx, units_per_em / 2);
    be16(&mut hmtx, 0);
    for (_, adv) in &chars {
        be16(&mut hmtx, *adv);
        be16(&mut hmtx, 0);
    }

    let mut cmap = Vec::new();
    be16(&mut cmap, 0);
    be16(&mut cmap, 1);
    be16(&mut cmap, 3);
    be16(&mut cmap, 10);
    be32(&mut cmap, 12);
    let n = chars.len() as u32;
    be16(&mut cmap, 12);
    be16(&mut cmap, 0);
    be32(&mut cmap, 16 + 12 * n);
    be32(&mut cmap, 0);
    be32(&mut cmap, n);
    for (i, (c, _)) in chars.iter().enumerate() {
        be32(&mut cmap, *c as u32);
        be32(&mut cmap, *c as u32);
        be32(&mut cmap, i as u32 + 1);
    }

    let tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"maxp", maxp),
    ];
    let mut out = Vec::new();
    be32(&mut out, 0x0001_0000);
    be16(&mut out, tables.len() as u16);
    be16(&mut out, 64);
    be16(&mut out, 2);
    be16(&mut out, 16);
    let mut offset = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        be32(&mut out, 0);
        be32(&mut out, offset as u32);
        be32(&mut out, data.len() as u32);
        let mut d = data.clone();
        while d.len() % 4 != 0 {
            d.push(0);
        }
        offset += d.len();
        body.extend_from_slice(&d);
    }
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_synth_font() {
        let data = synth_font(&[('A', 600), ('é', 550), ('日', 1000), ('😀', 1200)], 1000);
        let f = Font::parse(&data).unwrap();
        assert_eq!(f.units_per_em, 1000);
        assert_eq!(f.num_glyphs, 5);
        assert!(f.has_char('日'));
        assert!(f.has_char('😀'));
        assert!(!f.has_char('B'));
        assert_eq!(f.advance('A'), Some(600));
        assert_eq!(f.advance('😀'), Some(1200));
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(
            Font::parse(b"hello world!"),
            Err(FontError::BadMagic(_))
        ));
        assert!(matches!(
            Font::parse(&[0, 1, 0]),
            Err(FontError::Truncated(_))
        ));
    }

    #[test]
    fn parses_format4() {
        // Hand-built cmap format 4 with one segment 'a'..'c' -> glyphs 1..3 plus 0xFFFF end.
        let mut st = Vec::new();
        for x in [4u16, 32, 0, 4, 4, 1, 0] {
            st.extend_from_slice(&x.to_be_bytes());
        }
        for x in [
            0x63u16,
            0xFFFF,
            0,
            0x61,
            0xFFFF,
            (1i32 - 0x61) as u16,
            1,
            0,
            0,
        ] {
            st.extend_from_slice(&x.to_be_bytes());
        }
        let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        cmap.extend_from_slice(&st);
        let m = parse_cmap(&R(&cmap), 0).unwrap();
        assert_eq!(m.get(&0x61), Some(&1));
        assert_eq!(m.get(&0x63), Some(&3));
        assert_eq!(m.len(), 3);
    }
}
