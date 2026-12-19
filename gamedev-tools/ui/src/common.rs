//! Shared helpers: errors, file loading, string tables, Unicode width,
//! placeholder extraction and the exit-code convention used by every binary.

use std::collections::BTreeMap;
use std::path::Path;

/// Exit code: everything passed.
pub const EXIT_OK: i32 = 0;
/// Exit code: the input was read fine but a check failed.
pub const EXIT_FAIL: i32 = 1;
/// Exit code: usage, IO or parse error.
pub const EXIT_ERROR: i32 = 2;

/// Library error type shared by all tools.
#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {path}: {msg}")]
    Parse { path: String, msg: String },
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, UiError>;

/// Read a whole file as UTF-8 text (a leading BOM is stripped).
pub fn read_text(path: &Path) -> Result<String> {
    let s = std::fs::read_to_string(path).map_err(|e| UiError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    Ok(s.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(s))
}

/// Read a file as raw bytes.
pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| UiError::Io {
        path: path.display().to_string(),
        source: e,
    })
}

/// Write a text file, creating parent directories.
pub fn write_text(path: &Path, content: &str) -> Result<()> {
    if let Some(p) = path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p).map_err(|e| UiError::Io {
                path: p.display().to_string(),
                source: e,
            })?;
        }
    }
    std::fs::write(path, content).map_err(|e| UiError::Io {
        path: path.display().to_string(),
        source: e,
    })
}

pub fn parse_err(path: &Path, msg: impl std::fmt::Display) -> UiError {
    UiError::Parse {
        path: path.display().to_string(),
        msg: msg.to_string(),
    }
}

/// Parse a JSON file into a typed value.
pub fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let s = read_text(path)?;
    serde_json::from_str(&s).map_err(|e| parse_err(path, e))
}

/// Parse a TOML file into a typed value.
pub fn load_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let s = read_text(path)?;
    toml::from_str(&s).map_err(|e| parse_err(path, e))
}

/// Flat key -> string table (keys of nested JSON objects are joined with `.`).
pub type StringTable = BTreeMap<String, String>;

/// Load a string table from `.json` (flat or nested objects) or `.csv`
/// (`key,value` with optional header row `key,...`).
pub fn load_table(path: &Path) -> Result<StringTable> {
    let text = read_text(path)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "csv" {
        parse_csv_table(&text).map_err(|m| parse_err(path, m))
    } else {
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| parse_err(path, e))?;
        let mut out = StringTable::new();
        flatten_json("", &v, &mut out).map_err(|m| parse_err(path, m))?;
        Ok(out)
    }
}

fn flatten_json(
    prefix: &str,
    v: &serde_json::Value,
    out: &mut StringTable,
) -> std::result::Result<(), String> {
    match v {
        serde_json::Value::Object(map) => {
            for (k, val) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_json(&key, val, out)?;
            }
            Ok(())
        }
        serde_json::Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
            Ok(())
        }
        serde_json::Value::Null => Ok(()),
        other => {
            out.insert(prefix.to_string(), other.to_string());
            Ok(())
        }
    }
}

/// Minimal RFC-4180 CSV parser (quoted fields, doubled quotes, embedded newlines).
pub fn parse_csv(text: &str) -> std::result::Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut line = 1usize;
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                '\n' => {
                    line += 1;
                    field.push(c);
                }
                _ => field.push(c),
            }
        } else {
            match c {
                '"' if field.is_empty() => in_quotes = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    line += 1;
                    row.push(std::mem::take(&mut field));
                    if !(row.len() == 1 && row[0].is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(c),
            }
        }
    }
    if in_quotes {
        return Err(format!("unterminated quoted field (reached line {line})"));
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

fn parse_csv_table(text: &str) -> std::result::Result<StringTable, String> {
    let rows = parse_csv(text)?;
    let mut out = StringTable::new();
    for (i, r) in rows.iter().enumerate() {
        if i == 0 && r.first().map(|s| s.trim().eq_ignore_ascii_case("key")) == Some(true) {
            continue;
        }
        if r.len() < 2 {
            return Err(format!("row {} has fewer than 2 columns", i + 1));
        }
        out.insert(r[0].trim().to_string(), r[1].clone());
    }
    Ok(out)
}

/// True for code points that render double-width in a monospace / CJK context.
pub fn is_wide(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF |
        0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F |
        0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
}

/// True for combining marks / zero-width characters that do not start a new
/// user-perceived character.
pub fn is_zero_width(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A |
        0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 |
        0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x1AB0..=0x1AFF |
        0x1DC0..=0x1DFF | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 |
        0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0xFEFF)
}

/// Approximate grapheme count: chars minus combining / zero-width marks.
pub fn grapheme_len(s: &str) -> usize {
    s.chars().filter(|c| !is_zero_width(*c)).count()
}

/// Display width in "columns": wide CJK characters count 2, marks count 0.
pub fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if is_zero_width(c) || c == '\n' {
                0
            } else if is_wide(c) {
                2
            } else {
                1
            }
        })
        .sum()
}

/// Kinds of placeholders found in UI strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub enum Placeholder {
    /// `{name}` / `{0}` / `{count, plural, ...}` -> the argument name
    Brace(String),
    /// printf style: `%d`, `%s`, `%1$s`, `%.2f`
    Printf(String),
    /// markup tag name: `<b>`, `</b>`, `<color=#f00>` -> "b", "/b", "color"
    Tag(String),
}

impl std::fmt::Display for Placeholder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Placeholder::Brace(n) => write!(f, "{{{n}}}"),
            Placeholder::Printf(n) => write!(f, "{n}"),
            Placeholder::Tag(n) => write!(f, "<{n}>"),
        }
    }
}

/// Extract placeholders from a string (sorted, with multiplicity).
/// Only top-level `{...}` groups are reported; nested ICU bodies are skipped.
pub fn placeholders(s: &str) -> Vec<Placeholder> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            // find matching close brace
            let mut depth = 0;
            let mut j = i;
            while j < chars.len() {
                if chars[j] == '{' {
                    depth += 1;
                } else if chars[j] == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if j < chars.len() {
                let inner: String = chars[i + 1..j].iter().collect();
                let name: String = inner.split(',').next().unwrap_or("").trim().to_string();
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    out.push(Placeholder::Brace(name));
                }
                i = j + 1;
                continue;
            }
        } else if c == '%' {
            if chars.get(i + 1) == Some(&'%') {
                i += 2;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_digit() || "$.-+ #".contains(chars[j])) {
                j += 1;
            }
            if j < chars.len() && "dsifuxXeEgGc@".contains(chars[j]) {
                let spec: String = chars[i..=j].iter().collect();
                out.push(Placeholder::Printf(spec));
                i = j + 1;
                continue;
            }
        } else if c == '<' {
            let mut j = i + 1;
            let closing = chars.get(j) == Some(&'/');
            if closing {
                j += 1;
            }
            let start = j;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j > start {
                let name: String = chars[start..j].iter().collect();
                let mut k = j;
                while k < chars.len() && chars[k] != '>' && chars[k] != '<' {
                    k += 1;
                }
                if k < chars.len() && chars[k] == '>' {
                    let n = if closing { format!("/{name}") } else { name };
                    out.push(Placeholder::Tag(n));
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.sort();
    out
}

/// A single finding produced by a checker.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    pub code: String,
    pub location: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Issue {
    pub fn error(code: &str, location: impl Into<String>, message: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Error,
            code: code.into(),
            location: location.into(),
            message: message.into(),
        }
    }
    pub fn warning(code: &str, location: impl Into<String>, message: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Warning,
            code: code.into(),
            location: location.into(),
            message: message.into(),
        }
    }
}

/// Print issues as text or JSON and return the exit code
/// (1 if any error, or any warning when `strict`).
pub fn report(tool: &str, issues: &[Issue], json: bool, strict: bool) -> i32 {
    let errors = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count();
    let warnings = issues
        .iter()
        .filter(|i| i.severity == Severity::Warning)
        .count();
    let failed = errors > 0 || (strict && warnings > 0);
    if json {
        let v = serde_json::json!({
            "tool": tool,
            "ok": !failed,
            "errors": errors,
            "warnings": warnings,
            "issues": issues,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        for i in issues {
            let sev = match i.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            println!("{sev}[{}] {}: {}", i.code, i.location, i.message);
        }
        println!(
            "{tool}: {} ({errors} error(s), {warnings} warning(s))",
            if failed { "FAIL" } else { "OK" }
        );
    }
    if failed {
        EXIT_FAIL
    } else {
        EXIT_OK
    }
}

/// Run a binary body; map `Err` to exit code 2 with a message on stderr.
pub fn run_main(f: impl FnOnce() -> anyhow::Result<i32>) -> ! {
    let code = match f() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            EXIT_ERROR
        }
    };
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_mixed() {
        let p = placeholders(
            "Hi {name}, you have %d <b>new</b> items {count, plural, one {# x} other {# y}} 100%%",
        );
        assert!(p.contains(&Placeholder::Brace("name".into())));
        assert!(p.contains(&Placeholder::Brace("count".into())));
        assert!(p.contains(&Placeholder::Printf("%d".into())));
        assert!(p.contains(&Placeholder::Tag("b".into())));
        assert!(p.contains(&Placeholder::Tag("/b".into())));
        assert_eq!(p.len(), 5);
    }

    #[test]
    fn widths() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(grapheme_len("e\u{0301}te\u{0301}"), 3);
    }

    #[test]
    fn csv_quotes() {
        let rows = parse_csv("key,value\n\"a\",\"x, \"\"y\"\"\"\nb,z\n").unwrap();
        assert_eq!(rows[1][1], "x, \"y\"");
        assert_eq!(rows.len(), 3);
        assert!(parse_csv("\"oops").is_err());
    }
}
