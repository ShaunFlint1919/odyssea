//! Shared diagnostics: every finding carries `file:line:col` so editors and CI
//! annotations can jump straight to the offending source position.

use serde::Serialize;
use std::fmt;

/// Severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        })
    }
}

/// A located finding produced by any checker in this crate.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

impl Diagnostic {
    pub fn new(
        file: &str,
        line: u32,
        col: u32,
        severity: Severity,
        code: &str,
        message: impl Into<String>,
    ) -> Self {
        Diagnostic {
            file: file.to_string(),
            line,
            col,
            severity,
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn error(file: &str, line: u32, col: u32, code: &str, msg: impl Into<String>) -> Self {
        Self::new(file, line, col, Severity::Error, code, msg)
    }

    pub fn warning(file: &str, line: u32, col: u32, code: &str, msg: impl Into<String>) -> Self {
        Self::new(file, line, col, Severity::Warning, code, msg)
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}[{}]: {}",
            self.file, self.line, self.col, self.severity, self.code, self.message
        )
    }
}

/// Count diagnostics at or above `Severity::Error`.
pub fn error_count(diags: &[Diagnostic]) -> usize {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count()
}

/// Convert a byte offset in `src` to a 1-based (line, col) pair.
pub fn line_col(src: &str, offset: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut col = 1u32;
    for (i, ch) in src.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Positions (line, col) of each top-level element of a JSON array document.
/// Used to attach source locations to records parsed with serde_json, which
/// does not retain spans. Returns an empty vector if `src` is not an array.
pub fn json_array_element_positions(src: &str) -> Vec<(u32, u32)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let (mut line, mut col) = (1u32, 1u32);
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut expect_elem = false;
    for &b in bytes {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => {
                    if depth == 1 && expect_elem {
                        out.push((line, col));
                        expect_elem = false;
                    }
                    in_str = true;
                }
                b'[' | b'{' => {
                    if depth == 1 && expect_elem {
                        out.push((line, col));
                        expect_elem = false;
                    }
                    depth += 1;
                    if depth == 1 && b == b'[' {
                        expect_elem = true;
                    }
                }
                b']' | b'}' => depth -= 1,
                b',' if depth == 1 => expect_elem = true,
                b' ' | b'\t' | b'\r' | b'\n' => {}
                _ => {
                    if depth == 1 && expect_elem {
                        out.push((line, col));
                        expect_elem = false;
                    }
                }
            }
        }
        if b == b'\n' {
            line += 1;
            col = 1;
        } else if (b & 0xC0) != 0x80 {
            col += 1;
        }
    }
    out
}

/// Levenshtein distance, used for "did you mean" suggestions.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Closest candidate within a distance proportional to the name length.
pub fn suggest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (name.len() / 3).max(1);
    candidates
        .into_iter()
        .map(|c| (edit_distance(name, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_newlines() {
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert_eq!(line_col("x", 0), (1, 1));
    }

    #[test]
    fn json_positions_find_each_record() {
        let src = "[\n  {\"a\": [1,2]},\n  {\"b\": \"x,y\"}\n]";
        assert_eq!(json_array_element_positions(src), vec![(2, 3), (3, 3)]);
    }

    #[test]
    fn suggestions_use_edit_distance() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(suggest("damge", ["damage", "range"]), Some("damage"));
        assert_eq!(suggest("zzz", ["damage"]), None);
    }
}
