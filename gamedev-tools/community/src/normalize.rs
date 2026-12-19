//! Chat text normalization for filtering.
//!
//! Pipeline (applied identically to messages and to filter terms):
//! 1. **Case folding** (`char::to_lowercase`).
//! 2. **Homoglyph mapping**: Cyrillic / Greek look-alikes, accented Latin and
//!    full-width forms fold to ASCII (a TR39-style confusables subset).
//! 3. **Leetspeak mapping**: `0→o 1→i 3→e 4→a 5→s 7→t 8→b @→a $→s !→i |→l +→t`.
//! 4. **Separator stripping**: punctuation and zero-width characters inside a
//!    token are dropped (`b.a.d` → `bad`); runs of single-letter tokens are
//!    merged (`b a d` → `bad`); other whitespace becomes one space.
//! 5. **Repeated-letter collapse**: runs of the same symbol become one
//!    (`baaad` → `bad`).
//!
//! Every output byte keeps the original byte range it came from so matches can
//! be mapped back for masking. The output alphabet is `a-z`, `0-9` (digits
//! without a leet meaning) and space.

/// What one input character folds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    Sym(u8),
    Space,
    Strip,
}

/// Normalized text plus offsets into the original string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Normalized {
    pub bytes: Vec<u8>,
    /// Original byte range `[start, end)` for each normalized byte.
    pub spans: Vec<(u32, u32)>,
}

impl Normalized {
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes).expect("ascii")
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
        self.spans.clear();
    }

    /// True when position `i` is at a word boundary on the left.
    pub fn boundary_left(&self, i: usize) -> bool {
        i == 0 || self.bytes[i - 1] == b' '
    }

    /// True when position `end` (exclusive) is at a word boundary on the right.
    pub fn boundary_right(&self, end: usize) -> bool {
        end >= self.bytes.len() || self.bytes[end] == b' '
    }
}

fn leet(b: u8) -> u8 {
    match b {
        b'0' => b'o',
        b'1' => b'i',
        b'3' => b'e',
        b'4' => b'a',
        b'5' => b's',
        b'7' => b't',
        b'8' => b'b',
        b'@' => b'a',
        b'$' => b's',
        b'!' => b'i',
        b'|' => b'l',
        b'+' => b't',
        _ => b,
    }
}

/// Folds a non-ASCII lowercase character through the homoglyph table.
fn homoglyph(c: char) -> Option<u8> {
    let b = match c {
        // Cyrillic look-alikes
        'а' => b'a',
        'в' => b'b',
        'е' | 'ё' | 'є' => b'e',
        'к' => b'k',
        'м' => b'm',
        'н' => b'h',
        'о' => b'o',
        'р' => b'p',
        'с' => b'c',
        'т' => b't',
        'у' => b'y',
        'х' => b'x',
        'і' | 'ї' => b'i',
        'ј' => b'j',
        'ѕ' => b's',
        'ԁ' => b'd',
        'ԛ' => b'q',
        'ԝ' => b'w',
        'ɡ' => b'g',
        // Greek look-alikes
        'α' => b'a',
        'β' => b'b',
        'ε' => b'e',
        'ι' => b'i',
        'κ' => b'k',
        'ν' => b'v',
        'ο' => b'o',
        'ρ' => b'p',
        'τ' => b't',
        'υ' => b'u',
        'χ' => b'x',
        // Accented Latin
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => b'a',
        'ç' | 'ć' | 'č' => b'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' => b'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => b'i',
        'ñ' | 'ń' => b'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => b'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => b'u',
        'ý' | 'ÿ' => b'y',
        'ß' => b's',
        'š' => b's',
        'ž' => b'z',
        _ => return None,
    };
    Some(b)
}

/// Folds one character (the reference implementation).
pub fn fold_char(c: char) -> Fold {
    if c.is_whitespace() {
        return Fold::Space;
    }
    // Full-width ASCII variants → ASCII.
    let c = if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
        char::from_u32(c as u32 - 0xFF01 + 0x21).unwrap_or(c)
    } else {
        c
    };
    let lc = c.to_lowercase().next().unwrap_or(c);
    if lc.is_ascii() {
        let b = leet(lc as u8);
        if b.is_ascii_alphanumeric() {
            return Fold::Sym(b.to_ascii_lowercase());
        }
        return Fold::Strip;
    }
    match homoglyph(lc) {
        Some(b) => Fold::Sym(b),
        None => {
            if lc.is_alphanumeric() {
                // Unmapped letters from other scripts are kept as an opaque
                // symbol so they still separate words.
                Fold::Sym(b'_')
            } else {
                Fold::Strip
            }
        }
    }
}

/// Reference normalizer. Allocates freely; see [`FastNormalizer`] for the
/// optimized equivalent.
pub fn normalize(text: &str) -> Normalized {
    // Pass 1: tokens of folded symbols with spans.
    let mut tokens: Vec<Vec<(u8, u32, u32)>> = Vec::new();
    let mut cur: Vec<(u8, u32, u32)> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = (i + c.len_utf8()) as u32;
        match fold_char(c) {
            Fold::Space => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            Fold::Strip => {}
            Fold::Sym(b) => cur.push((b, i as u32, end)),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    // Pass 2: join tokens (merging runs of single-symbol tokens) and collapse
    // repeated symbols.
    let mut out = Normalized::default();
    let mut prev_len = 0usize;
    for (ti, tok) in tokens.iter().enumerate() {
        if ti > 0 && !(prev_len == 1 && tok.len() == 1) {
            let s = out.spans.last().map(|s| s.1).unwrap_or(0);
            out.bytes.push(b' ');
            out.spans.push((s, s));
        }
        for &(b, s, e) in tok {
            if out.bytes.last() == Some(&b) {
                if let Some(last) = out.spans.last_mut() {
                    last.1 = e;
                }
            } else {
                out.bytes.push(b);
                out.spans.push((s, e));
            }
        }
        prev_len = tok.len();
    }
    out
}

/// Optimized normalizer with output identical to [`normalize`]: one pass,
/// no per-token allocations, a 128-entry lookup table for ASCII (the common
/// case) and reusable output buffers.
#[derive(Debug, Clone)]
pub struct FastNormalizer {
    /// 0 = strip, 1 = space, otherwise the output symbol.
    table: [u8; 128],
}

impl Default for FastNormalizer {
    fn default() -> Self {
        Self::new()
    }
}

fn encode(f: Fold) -> u8 {
    match f {
        Fold::Strip => 0,
        Fold::Space => 1,
        Fold::Sym(b) => b,
    }
}

#[inline]
fn push_collapse(out: &mut Normalized, b: u8, s: u32, e: u32) {
    if out.bytes.last() == Some(&b) {
        if let Some(last) = out.spans.last_mut() {
            last.1 = e;
        }
    } else {
        out.bytes.push(b);
        out.spans.push((s, e));
    }
}

impl FastNormalizer {
    pub fn new() -> Self {
        let mut table = [0u8; 128];
        for (b, slot) in table.iter_mut().enumerate() {
            *slot = encode(fold_char(b as u8 as char));
        }
        FastNormalizer { table }
    }

    /// Folds the character starting at byte `i` of `text`: returns
    /// (0 = strip | 1 = space | symbol, byte width).
    #[inline(always)]
    pub fn fold_at(&self, text: &str, i: usize) -> (u8, usize) {
        let b = text.as_bytes()[i];
        if b < 128 {
            (self.table[b as usize], 1)
        } else {
            let c = text[i..].chars().next().unwrap_or('\u{FFFD}');
            (encode(fold_char(c)), c.len_utf8())
        }
    }

    /// Normalizes `text` into `out` (cleared first).
    pub fn normalize_into(&self, text: &str, out: &mut Normalized) {
        out.clear();
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut prev_len = 0usize;
        let mut cur_len = 0usize;
        let mut have_prev = false;
        while i < bytes.len() {
            let b = bytes[i];
            let (f, w) = if b < 128 {
                (self.table[b as usize], 1)
            } else {
                let c = text[i..].chars().next().unwrap_or('\u{FFFD}');
                (encode(fold_char(c)), c.len_utf8())
            };
            match f {
                0 => {}
                1 => {
                    if cur_len > 0 {
                        Self::end_token(out, &mut prev_len, &mut cur_len, &mut have_prev);
                    }
                }
                sym => {
                    if cur_len == 0 && have_prev {
                        let s = out.spans.last().map(|s| s.1).unwrap_or(0);
                        out.bytes.push(b' ');
                        out.spans.push((s, s));
                    }
                    push_collapse(out, sym, i as u32, (i + w) as u32);
                    cur_len += 1;
                }
            }
            i += w;
        }
        if cur_len > 0 {
            Self::end_token(out, &mut prev_len, &mut cur_len, &mut have_prev);
        }
    }

    /// Like [`Self::normalize_into`] but produces only the normalized bytes
    /// (no offset map). Used as a cheap first pass: most chat lines match
    /// nothing, and they never need the spans.
    pub fn normalize_bytes_into(&self, text: &str, out: &mut Vec<u8>) {
        out.clear();
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut prev_len = 0usize;
        let mut cur_len = 0usize;
        let mut have_prev = false;
        while i < bytes.len() {
            let b = bytes[i];
            let f = if b < 128 {
                i += 1;
                self.table[b as usize]
            } else {
                let c = text[i..].chars().next().unwrap_or('\u{FFFD}');
                i += c.len_utf8();
                encode(fold_char(c))
            };
            if f > 1 {
                if cur_len == 0 && have_prev {
                    out.push(b' ');
                }
                if out.last() != Some(&f) {
                    out.push(f);
                }
                cur_len += 1;
            } else if f == 1 && cur_len > 0 {
                if have_prev && prev_len == 1 && cur_len == 1 {
                    if let Some(y) = out.pop() {
                        out.pop();
                        if out.last() != Some(&y) {
                            out.push(y);
                        }
                    }
                }
                prev_len = cur_len;
                cur_len = 0;
                have_prev = true;
            }
        }
        if cur_len > 0 && have_prev && prev_len == 1 && cur_len == 1 {
            if let Some(y) = out.pop() {
                out.pop();
                if out.last() != Some(&y) {
                    out.push(y);
                }
            }
        }
    }

    #[inline]
    fn end_token(
        out: &mut Normalized,
        prev_len: &mut usize,
        cur_len: &mut usize,
        have_prev: &mut bool,
    ) {
        if *have_prev && *prev_len == 1 && *cur_len == 1 {
            // Merge spaced-out single letters: drop the joining space and
            // re-push the letter so repeated-letter collapse still applies.
            if let (Some(y), Some(sp)) = (out.bytes.pop(), out.spans.pop()) {
                out.bytes.pop();
                out.spans.pop();
                push_collapse(out, y, sp.0, sp.1);
            }
        }
        *prev_len = *cur_len;
        *cur_len = 0;
        *have_prev = true;
    }
}

/// Normalizes a filter term (spans are discarded).
pub fn normalize_term(term: &str) -> Vec<u8> {
    normalize(term).bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_obfuscations() {
        assert_eq!(normalize("B4DW0RD").as_str(), "badword");
        assert_eq!(normalize("b.a.d-w_o*r*d").as_str(), "badword");
        assert_eq!(normalize("b a d w o r d").as_str(), "badword");
        assert_eq!(normalize("baaaaadwooord").as_str(), "badword");
        assert_eq!(normalize("bаdwоrԁ").as_str(), "badword"); // Cyrillic а о ԁ
        assert_eq!(normalize("Ｂａｄ ｗｏｒｄ").as_str(), "bad word");
        assert_eq!(normalize("bad\u{200B}word").as_str(), "badword");
    }

    #[test]
    fn spans_map_back() {
        let t = "hi  B@@D guy";
        let n = normalize(t);
        assert_eq!(n.as_str(), "hi bad guy");
        let i = n.as_str().find("bad").unwrap();
        let (s, _) = n.spans[i];
        let (_, e) = n.spans[i + 2];
        assert_eq!(&t[s as usize..e as usize], "B@@D");
    }

    #[test]
    fn fast_matches_reference_on_random_text() {
        let alphabet: Vec<char> = "abcdeo01345 7@$!|+.-_*  \tXYZ\u{430}\u{43E}\u{3B1}\u{FF21}\u{200B}\u{E9}\u{4E2D}\u{1F600}"
            .chars()
            .collect();
        let mut r = crate::rng::Rng::new(11);
        let fast = FastNormalizer::new();
        let mut out = Normalized::default();
        for _ in 0..3000 {
            let len = r.below(24);
            let s: String = (0..len).map(|_| *r.pick(&alphabet)).collect();
            fast.normalize_into(&s, &mut out);
            let reference = normalize(&s);
            assert_eq!(out, reference, "input {s:?}");
            let mut bytes = Vec::new();
            fast.normalize_bytes_into(&s, &mut bytes);
            assert_eq!(bytes, reference.bytes, "bytes-only, input {s:?}");
        }
    }

    #[test]
    fn words_stay_separate() {
        // multi-letter tokens are not glued together
        assert_eq!(normalize("bad wordsmith").as_str(), "bad wordsmith");
        assert!(normalize("x").boundary_left(0));
    }
}
