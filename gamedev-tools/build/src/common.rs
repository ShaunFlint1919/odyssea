//! Shared helpers: error type, hashing, atomic writes, path normalization,
//! glob matching, JSON dotted paths, semantic versions and PNG headers.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

/// Library-level error type shared by every tool.
#[derive(Debug, thiserror::Error)]
pub enum GdtError {
    #[error("I/O error on {path}: {source}")]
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

pub type Result<T> = std::result::Result<T, GdtError>;

impl GdtError {
    pub fn io(path: impl AsRef<Path>, source: std::io::Error) -> Self {
        GdtError::Io {
            path: path.as_ref().display().to_string(),
            source,
        }
    }
    pub fn parse(path: impl AsRef<Path>, msg: impl fmt::Display) -> Self {
        GdtError::Parse {
            path: path.as_ref().display().to_string(),
            msg: msg.to_string(),
        }
    }
}

/// Exit code for a successful run.
pub const EXIT_OK: i32 = 0;
/// Exit code for a validation / check failure.
pub const EXIT_FAIL: i32 = 1;
/// Exit code for usage, I/O and parse errors.
pub const EXIT_ERROR: i32 = 2;

/// Runs a binary's main body, mapping errors to exit code 2.
pub fn run_main(f: impl FnOnce() -> anyhow::Result<i32>) -> ExitCode {
    match f() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(EXIT_ERROR as u8)
        }
    }
}

/// Converts a boolean "passed" into an exit code.
pub fn exit_for(passed: bool) -> i32 {
    if passed {
        EXIT_OK
    } else {
        EXIT_FAIL
    }
}

// ---------------------------------------------------------------- hashing

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Incremental 64-bit FNV-1a hasher.
#[derive(Debug, Clone, Copy)]
pub struct Fnv64(u64);

impl Default for Fnv64 {
    fn default() -> Self {
        Fnv64(FNV_OFFSET)
    }
}

impl Fnv64 {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }
    /// Hashes a length-prefixed field so that ("ab","c") != ("a","bc").
    pub fn field(&mut self, bytes: &[u8]) {
        self.update(&(bytes.len() as u64).to_le_bytes());
        self.update(bytes);
    }
    pub fn finish(&self) -> u64 {
        // final avalanche (xxhash-style) to spread low-entropy inputs
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        h ^= h >> 33;
        h
    }
}

/// Small, fast, deterministic hasher for hot integer-keyed maps (FxHash
/// style: rotate, xor, multiply). Not DoS resistant; only for in-process
/// tables whose iteration order is never observed.
#[derive(Debug, Clone, Copy, Default)]
pub struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// `BuildHasher` for [`FxHasher`].
pub type FxBuild = std::hash::BuildHasherDefault<FxHasher>;

/// One-shot FNV-1a (with avalanche) of a byte slice.
pub fn hash64(bytes: &[u8]) -> u64 {
    let mut h = Fnv64::new();
    h.update(bytes);
    h.finish()
}

/// 16-character lowercase hex rendering of a 64-bit hash.
pub fn hex64(v: u64) -> String {
    format!("{v:016x}")
}

// ---------------------------------------------------------------- files

/// Reads a file to a string with a path-carrying error.
pub fn read_string(path: impl AsRef<Path>) -> Result<String> {
    let p = path.as_ref();
    fs::read_to_string(p).map_err(|e| GdtError::io(p, e))
}

/// Reads a file to bytes with a path-carrying error.
pub fn read_bytes(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let p = path.as_ref();
    fs::read(p).map_err(|e| GdtError::io(p, e))
}

/// Parses a TOML file into `T`.
pub fn read_toml<T: serde::de::DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    let p = path.as_ref();
    let text = read_string(p)?;
    toml::from_str(&text).map_err(|e| GdtError::parse(p, e))
}

/// Parses a JSON file into `T`.
pub fn read_json<T: serde::de::DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    let p = path.as_ref();
    let text = read_string(p)?;
    serde_json::from_str(&text).map_err(|e| GdtError::parse(p, e))
}

/// Writes `bytes` atomically: write to a sibling temp file, fsync, rename.
pub fn atomic_write(path: impl AsRef<Path>, bytes: &[u8]) -> Result<()> {
    let p = path.as_ref();
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir).map_err(|e| GdtError::io(&dir, e))?;
    let name = p
        .file_name()
        .ok_or_else(|| GdtError::Invalid(format!("not a file path: {}", p.display())))?;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".{}.tmp{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| GdtError::io(&tmp, e))?;
        f.write_all(bytes).map_err(|e| GdtError::io(&tmp, e))?;
        f.sync_all().map_err(|e| GdtError::io(&tmp, e))?;
    }
    fs::rename(&tmp, p).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        GdtError::io(p, e)
    })
}

/// Recursively lists regular files below `root`, returned as sorted,
/// '/'-separated paths relative to `root`.
pub fn walk_files(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(|e| GdtError::io(&dir, e))?;
        for entry in rd {
            let entry = entry.map_err(|e| GdtError::io(&dir, e))?;
            let path = entry.path();
            let ft = entry.file_type().map_err(|e| GdtError::io(&path, e))?;
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(normalize_path(&rel.to_string_lossy()));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Normalizes a path string: backslashes to '/', removes '.' segments and
/// resolves '..' lexically. A leading '..' that escapes the root is kept.
pub fn normalize_path(p: &str) -> String {
    let unified = p.replace('\\', "/");
    let absolute = unified.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in unified.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(last) if *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Joins a reference relative to the directory of `from` (both normalized).
pub fn join_relative(from: &str, reference: &str) -> String {
    let dir = match from.rfind('/') {
        Some(i) => &from[..i],
        None => "",
    };
    if dir.is_empty() {
        normalize_path(reference)
    } else {
        normalize_path(&format!("{dir}/{reference}"))
    }
}

/// Glob matching on '/'-separated paths. Supports `*` (within a segment),
/// `?` (one char) and `**` (any number of segments).
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat, &segs)
}

fn match_segments(pat: &[&str], segs: &[&str]) -> bool {
    match pat.first() {
        None => segs.is_empty(),
        Some(&"**") => (0..=segs.len()).any(|i| match_segments(&pat[1..], &segs[i..])),
        Some(p) => {
            !segs.is_empty() && wildcard(p.as_bytes(), segs[0].as_bytes()) && {
                match_segments(&pat[1..], &segs[1..])
            }
        }
    }
}

/// Single-segment wildcard match with `*` and `?` (iterative, backtracking).
pub fn wildcard(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

// ---------------------------------------------------------------- JSON paths

/// Looks up a dotted path (`a.b.0.c`) in a JSON value. Numeric segments
/// index arrays.
pub fn json_get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in path.split('.').filter(|s| !s.is_empty()) {
        cur = match cur {
            Value::Object(m) => m.get(seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Sets a dotted path in a JSON object tree, creating intermediate objects.
pub fn json_set(v: &mut Value, path: &str, new: Value) -> Result<()> {
    let segs: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    let (last, parents) = segs
        .split_last()
        .ok_or_else(|| GdtError::Invalid("empty JSON path".into()))?;
    let mut cur = v;
    for seg in parents {
        if !cur.is_object() {
            return Err(GdtError::Invalid(format!(
                "cannot descend into non-object at '{seg}' of '{path}'"
            )));
        }
        let map = cur.as_object_mut().expect("checked object");
        cur = map
            .entry((*seg).to_string())
            .or_insert_with(|| Value::Object(Default::default()));
    }
    match cur {
        Value::Object(m) => {
            m.insert((*last).to_string(), new);
            Ok(())
        }
        _ => Err(GdtError::Invalid(format!(
            "parent of '{path}' is not an object"
        ))),
    }
}

/// Removes a dotted path, returning the removed value.
pub fn json_remove(v: &mut Value, path: &str) -> Option<Value> {
    let segs: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    let (last, parents) = segs.split_last()?;
    let mut cur = v;
    for seg in parents {
        cur = cur.as_object_mut()?.get_mut(*seg)?;
    }
    cur.as_object_mut()?.remove(*last)
}

/// Short type name of a JSON value.
pub fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

// ---------------------------------------------------------------- semver

/// A `major.minor.patch` version (pre-release tags are ignored).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Version {
            major,
            minor,
            patch,
        }
    }

    /// Parses `1`, `1.2`, `1.2.3`, optionally prefixed with `v` and with a
    /// `-pre`/`+build` suffix that is discarded.
    pub fn parse(s: &str) -> Result<Self> {
        let t = s.trim().trim_start_matches('v');
        let core = t.split(['-', '+']).next().unwrap_or("");
        let parts: Vec<&str> = core.split('.').collect();
        if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
            return Err(GdtError::Invalid(format!("bad version '{s}'")));
        }
        let mut nums = [0u64; 3];
        for (i, p) in parts.iter().enumerate() {
            nums[i] = p
                .parse()
                .map_err(|_| GdtError::Invalid(format!("bad version '{s}'")))?;
        }
        Ok(Version::new(nums[0], nums[1], nums[2]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

// ---------------------------------------------------------------- PNG

/// Reads width/height from a PNG IHDR header, if the bytes look like a PNG.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

/// Builds a minimal PNG header (signature + IHDR) — used by tests.
pub fn png_header(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    v
}

/// Renders a serializable value as pretty JSON (infallible for our types).
pub fn to_json_pretty<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fnv_is_stable_and_field_separated() {
        assert_eq!(hash64(b"abc"), hash64(b"abc"));
        assert_ne!(hash64(b"abc"), hash64(b"abd"));
        let mut a = Fnv64::new();
        a.field(b"ab");
        a.field(b"c");
        let mut b = Fnv64::new();
        b.field(b"a");
        b.field(b"bc");
        assert_ne!(a.finish(), b.finish());
    }

    #[test]
    fn normalize_and_join() {
        assert_eq!(normalize_path("a\\b/./c/../d"), "a/b/d");
        assert_eq!(normalize_path("../x"), "../x");
        assert_eq!(join_relative("lvl/main.json", "../tex/a.png"), "tex/a.png");
        assert_eq!(join_relative("main.json", "a.png"), "a.png");
    }

    #[test]
    fn globbing() {
        assert!(glob_match("assets/**/*.json", "assets/a/b/c.json"));
        assert!(glob_match("assets/**/*.json", "assets/c.json"));
        assert!(!glob_match("assets/*.json", "assets/a/c.json"));
        assert!(glob_match("*.t?t", "readme.txt"));
        assert!(!glob_match("*.png", "a.pngx"));
    }

    #[test]
    fn json_paths() {
        let mut v = json!({"a": {"b": [1, {"c": 2}]}});
        assert_eq!(json_get(&v, "a.b.1.c"), Some(&json!(2)));
        json_set(&mut v, "x.y", json!(true)).unwrap();
        assert_eq!(json_get(&v, "x.y"), Some(&json!(true)));
        assert_eq!(json_remove(&mut v, "x.y"), Some(json!(true)));
        assert!(json_get(&v, "x.y").is_none());
    }

    #[test]
    fn versions_and_png() {
        assert_eq!(Version::parse("v1.2").unwrap(), Version::new(1, 2, 0));
        assert!(Version::parse("1.x").is_err());
        assert!(Version::parse("1.2.3-beta").unwrap() > Version::new(1, 2, 2));
        assert_eq!(png_dimensions(&png_header(512, 256)), Some((512, 256)));
        assert_eq!(png_dimensions(b"not a png at all, sorry......"), None);
    }

    #[test]
    fn atomic_write_roundtrip() {
        let dir = std::env::temp_dir().join(format!("gdt-build-aw-{}", std::process::id()));
        let p = dir.join("sub/out.txt");
        atomic_write(&p, b"hello").unwrap();
        assert_eq!(read_string(&p).unwrap(), "hello");
        let _ = fs::remove_dir_all(&dir);
    }
}
