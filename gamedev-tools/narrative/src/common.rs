//! Shared plumbing: error type, diagnostics, file loading, deterministic RNG.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fmt;
use std::path::Path;
use std::process::ExitCode;

/// Library error type. Binaries map these to exit code 2 (usage / IO / parse).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {err}")]
    Io { path: String, err: std::io::Error },
    #[error("{path}: TOML parse error: {msg}")]
    Toml { path: String, msg: String },
    #[error("{path}: JSON parse error: {err}")]
    Json {
        path: String,
        err: serde_json::Error,
    },
    #[error("{0}")]
    Parse(String),
    #[error("{0}")]
    Usage(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Small, fast, deterministic hasher for hot in-process maps (FxHash style:
/// rotate, xor, multiply). Not DoS resistant; only for maps whose iteration
/// order is never observed.
#[derive(Debug, Clone, Copy, Default)]
pub struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let mut w = [0u8; 8];
            w.copy_from_slice(c);
            self.add(u64::from_le_bytes(w));
        }
        for &b in chunks.remainder() {
            self.add(u64::from(b));
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.add(u64::from(v));
    }
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    fn write_i64(&mut self, v: i64) {
        self.add(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// `BuildHasher` for [`FxHasher`].
pub type FxBuild = std::hash::BuildHasherDefault<FxHasher>;

/// Exit code: everything passed.
pub const EXIT_OK: u8 = 0;
/// Exit code: a check found problems.
pub const EXIT_FAIL: u8 = 1;
/// Exit code: usage, IO or parse error.
pub const EXIT_USAGE: u8 = 2;

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|err| Error::Io {
        path: path.display().to_string(),
        err,
    })
}

pub fn parse_toml<T: DeserializeOwned>(text: &str, path: &str) -> Result<T> {
    toml::from_str(text).map_err(|e| Error::Toml {
        path: path.to_string(),
        msg: e.to_string().trim().replace('\n', " | "),
    })
}

pub fn load_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_text(path)?;
    parse_toml(&text, &path.display().to_string())
}

pub fn load_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_text(path)?;
    serde_json::from_str(&text).map_err(|err| Error::Json {
        path: path.display().to_string(),
        err,
    })
}

/// Write `contents` to `path`, or to stdout when `path` is `None`.
pub fn write_output(path: Option<&Path>, contents: &str) -> Result<()> {
    match path {
        Some(p) => {
            if let Some(dir) = p.parent() {
                if !dir.as_os_str().is_empty() {
                    std::fs::create_dir_all(dir).map_err(|err| Error::Io {
                        path: dir.display().to_string(),
                        err,
                    })?;
                }
            }
            std::fs::write(p, contents).map_err(|err| Error::Io {
                path: p.display().to_string(),
                err,
            })
        }
        None => {
            print!("{contents}");
            Ok(())
        }
    }
}

/// Find the 1-based line of the first line containing both `key` and `"value"`.
/// Used to point TOML-based diagnostics at the right record.
pub fn locate(text: &str, key: &str, value: &str) -> Option<usize> {
    let quoted = format!("\"{value}\"");
    text.lines()
        .position(|l| {
            let t = l.trim_start();
            t.starts_with(key) && t.contains(&quoted)
        })
        .map(|i| i + 1)
}

/// [`locate`] for many lookups in one text: the first time a key is used,
/// every line that starts with it is indexed by the contents of each pair of
/// adjacent quotes, so each later lookup is a hash probe instead of a scan of
/// the whole text. Answers are identical to [`locate`] (values containing a
/// quote fall back to it).
pub struct Locator<'t> {
    text: &'t str,
    index: std::cell::RefCell<
        std::collections::HashMap<String, std::collections::HashMap<&'t str, usize>>,
    >,
}

impl<'t> Locator<'t> {
    pub fn new(text: &'t str) -> Self {
        Locator {
            text,
            index: Default::default(),
        }
    }

    pub fn find(&self, key: &str, value: &str) -> Option<usize> {
        if value.contains('"') {
            return locate(self.text, key, value);
        }
        let mut index = self.index.borrow_mut();
        let by_value = index.entry(key.to_string()).or_insert_with(|| {
            let mut m = std::collections::HashMap::new();
            for (i, l) in self.text.lines().enumerate() {
                if !l.trim_start().starts_with(key) {
                    continue;
                }
                let quotes: Vec<usize> = l.match_indices('"').map(|(p, _)| p).collect();
                for w in quotes.windows(2) {
                    m.entry(&l[w[0] + 1..w[1]]).or_insert(i + 1);
                }
            }
            m
        });
        by_value.get(value).copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

/// A single finding, optionally anchored at `file:line`.
#[derive(Debug, Clone, Serialize)]
pub struct Diag {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

impl Diag {
    pub fn error(code: &str, message: impl Into<String>) -> Self {
        Diag {
            severity: Severity::Error,
            code: code.to_string(),
            message: message.into(),
            file: None,
            line: None,
        }
    }
    pub fn warning(code: &str, message: impl Into<String>) -> Self {
        Diag {
            severity: Severity::Warning,
            ..Diag::error(code, message)
        }
    }
    pub fn at(mut self, file: &str, line: Option<usize>) -> Self {
        self.file = Some(file.to_string());
        self.line = line;
        self
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Diag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => write!(f, "{file}:{line}: ")?,
            (Some(file), None) => write!(f, "{file}: ")?,
            _ => {}
        }
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}[{}]: {}", self.code, self.message)
    }
}

pub fn error_count(diags: &[Diag]) -> usize {
    diags.iter().filter(|d| d.is_error()).count()
}

/// Print diagnostics to stderr as text (JSON output is handled by each tool).
pub fn print_diags(diags: &[Diag]) {
    for d in diags {
        eprintln!("{d}");
    }
}

/// Exit code for a finished check run.
pub fn check_exit(diags: &[Diag]) -> ExitCode {
    if error_count(diags) > 0 {
        ExitCode::from(EXIT_FAIL)
    } else {
        ExitCode::from(EXIT_OK)
    }
}

/// Standard binary epilogue: map a lib/anyhow error to exit code 2.
pub fn run_main(f: impl FnOnce() -> anyhow::Result<ExitCode>) -> ExitCode {
    match f() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// SplitMix64: tiny deterministic RNG so simulations are reproducible by seed.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Uniform in [0, n). `n` must be > 0.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Render rows as an aligned plain-text table.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(c.chars().count());
            }
        }
    }
    let mut out = String::new();
    let line = |cells: Vec<&str>, out: &mut String| {
        let parts: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:<w$}", c, w = widths[i]))
            .collect();
        out.push_str(parts.join("  ").trim_end());
        out.push('\n');
    };
    line(headers.to_vec(), &mut out);
    let sep: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    line(sep.iter().map(String::as_str).collect(), &mut out);
    for r in rows {
        line(r.iter().map(|s| s.as_str()).collect(), &mut out);
    }
    out
}

/// Tarjan's strongly-connected components over an adjacency list.
pub fn sccs(n: usize, adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct T<'a> {
        adj: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(t: &mut T, v: usize) {
        t.index[v] = Some(t.next);
        t.low[v] = t.next;
        t.next += 1;
        t.stack.push(v);
        t.on[v] = true;
        for &w in &t.adj[v] {
            match t.index[w] {
                None => {
                    visit(t, w);
                    t.low[v] = t.low[v].min(t.low[w]);
                }
                Some(iw) if t.on[w] => t.low[v] = t.low[v].min(iw),
                _ => {}
            }
        }
        if Some(t.low[v]) == t.index[v] {
            let mut comp = Vec::new();
            while let Some(w) = t.stack.pop() {
                t.on[w] = false;
                comp.push(w);
                if w == v {
                    break;
                }
            }
            t.out.push(comp);
        }
    }
    let mut t = T {
        adj,
        index: vec![None; n],
        low: vec![0; n],
        on: vec![false; n],
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for v in 0..n {
        if t.index[v].is_none() {
            visit(&mut t, v);
        }
    }
    t.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locator_matches_locate() {
        let text = "id = \"a\"\n  id = \"b\" # \"a\"\nidx = \"c\"\nname = \"a\"\nid = \"\"\nid = \"q\"\"\nid = \"b\"\n";
        let loc = Locator::new(text);
        for key in ["id", "name", "idx", "x"] {
            for v in ["a", "b", "c", "", "q", "q\"", "\"", "zz"] {
                assert_eq!(loc.find(key, v), locate(text, key, v), "{key} {v}");
            }
        }
    }

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            let x = a.next_f64();
            assert_eq!(x, b.next_f64());
            assert!((0.0..1.0).contains(&x));
            assert!(a.below(5) < 5);
            b.below(5);
        }
    }

    #[test]
    fn diag_display_and_locate() {
        let text = "[[item]]\nid = \"lamp\"\n";
        assert_eq!(locate(text, "id", "lamp"), Some(2));
        let d = Diag::error("E1", "bad").at("x.toml", Some(2));
        assert_eq!(d.to_string(), "x.toml:2: error[E1]: bad");
    }

    #[test]
    fn table_aligns() {
        let t = table(&["a", "bb"], &[vec!["xyz".into(), "1".into()]]);
        assert!(t.starts_with("a    bb\n"));
    }
}
