//! `ship-symbolize`: crash stack symbolizer.
//!
//! Loads a linker map (address, size, symbol, object), validates that the
//! ranges do not overlap, then resolves the raw frame addresses of a crash
//! log via binary search (with ASLR rebasing) and groups crashes into
//! buckets by their top meaningful frames.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::common::{hash64, hex64, GdtError, Result};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Symbol {
    pub addr: u64,
    pub size: u64,
    pub name: String,
    pub object: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SymbolMap {
    pub image: String,
    pub base: Option<u64>,
    pub symbols: Vec<Symbol>,
}

pub fn parse_hex(s: &str) -> Option<u64> {
    let t = s.trim().trim_end_matches([',', ':']);
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if t.is_empty() {
        return None;
    }
    u64::from_str_radix(t, 16).ok()
}

fn is_object(tok: &str) -> bool {
    [".o", ".obj", ".lib", ".a"]
        .iter()
        .any(|e| tok.ends_with(e))
}

impl SymbolMap {
    /// Parses the map text format:
    ///
    /// ```text
    /// image game.exe base 0x140000000
    /// 0x140001000 0x200 Game::Update(float) game.obj
    /// ```
    pub fn parse(text: &str) -> Result<Self> {
        let mut map = SymbolMap::default();
        for (ln, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            let toks: Vec<&str> = line.split_whitespace().collect();
            if toks[0] == "image" {
                map.image = toks.get(1).copied().unwrap_or_default().to_string();
                if let Some(i) = toks.iter().position(|t| *t == "base") {
                    map.base = toks.get(i + 1).and_then(|t| parse_hex(t));
                }
                continue;
            }
            let bad = || GdtError::Invalid(format!("map line {}: '{line}'", ln + 1));
            if toks.len() < 3 {
                return Err(bad());
            }
            let addr = parse_hex(toks[0]).ok_or_else(bad)?;
            let size = parse_hex(toks[1]).ok_or_else(bad)?;
            let mut rest = &toks[2..];
            let mut object = None;
            if rest.len() > 1 && is_object(rest[rest.len() - 1]) {
                object = Some(rest[rest.len() - 1].to_string());
                rest = &rest[..rest.len() - 1];
            }
            map.symbols.push(Symbol {
                addr,
                size,
                name: rest.join(" "),
                object,
            });
        }
        map.symbols.sort_by_key(|s| s.addr);
        for w in map.symbols.windows(2) {
            if w[0].addr + w[0].size > w[1].addr {
                return Err(GdtError::Invalid(format!(
                    "overlapping symbols '{}' and '{}' at {:#x}",
                    w[0].name, w[1].name, w[1].addr
                )));
            }
        }
        Ok(map)
    }

    /// Resolves an address (already rebased) to (symbol, offset).
    pub fn lookup(&self, addr: u64) -> Option<(&Symbol, u64)> {
        let idx = self.symbols.partition_point(|s| s.addr <= addr);
        let s = self.symbols.get(idx.checked_sub(1)?)?;
        let off = addr - s.addr;
        (off < s.size.max(1)).then_some((s, off))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    pub index: usize,
    pub raw: u64,
    pub symbol: Option<String>,
    pub offset: u64,
    pub object: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Crash {
    pub id: String,
    pub reason: String,
    pub load_base: Option<u64>,
    pub frames: Vec<Frame>,
}

/// Parses a crash log made of `=== CRASH <id> ===` sections containing
/// `reason:`, `load_base:` and `#N 0xADDR` frame lines.
pub fn parse_crash_log(text: &str) -> Result<Vec<Crash>> {
    let mut crashes: Vec<Crash> = Vec::new();
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("===") {
            let id = rest
                .trim_matches(|c: char| c == '=' || c.is_whitespace())
                .trim_start_matches("CRASH")
                .trim()
                .to_string();
            crashes.push(Crash {
                id: if id.is_empty() {
                    format!("{}", crashes.len() + 1)
                } else {
                    id
                },
                reason: String::new(),
                load_base: None,
                frames: Vec::new(),
            });
            continue;
        }
        let Some(cur) = crashes.last_mut() else {
            continue;
        };
        if let Some(r) = line.strip_prefix("reason:") {
            cur.reason = r.trim().to_string();
        } else if let Some(b) = line
            .strip_prefix("load_base:")
            .or_else(|| line.strip_prefix("image_base:"))
        {
            cur.load_base = Some(parse_hex(b).ok_or_else(|| {
                GdtError::Invalid(format!("crash log line {}: bad base '{b}'", ln + 1))
            })?);
        } else if let Some(f) = line.strip_prefix('#') {
            let mut toks = f.split_whitespace();
            let index = toks
                .next()
                .and_then(|t| t.parse().ok())
                .unwrap_or(cur.frames.len());
            let addr = toks.find_map(parse_hex).ok_or_else(|| {
                GdtError::Invalid(format!("crash log line {}: frame without address", ln + 1))
            })?;
            cur.frames.push(Frame {
                index,
                raw: addr,
                symbol: None,
                offset: 0,
                object: None,
            });
        }
    }
    Ok(crashes)
}

/// Symbolizes crashes in place; returns (resolved, unresolved) frame counts.
pub fn symbolize(map: &SymbolMap, crashes: &mut [Crash]) -> (usize, usize) {
    let (mut ok, mut bad) = (0, 0);
    for c in crashes.iter_mut() {
        for f in c.frames.iter_mut() {
            let addr = match (c.load_base, map.base) {
                (Some(load), Some(pref)) => f.raw.wrapping_sub(load).wrapping_add(pref),
                _ => f.raw,
            };
            match map.lookup(addr) {
                Some((s, off)) => {
                    f.symbol = Some(s.name.clone());
                    f.offset = off;
                    f.object = s.object.clone();
                    ok += 1;
                }
                None => bad += 1,
            }
        }
    }
    (ok, bad)
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub signature: String,
    pub hash: String,
    pub count: usize,
    pub crashes: Vec<String>,
    pub reasons: Vec<String>,
}

/// Computes a crash signature from the top `depth` frames, skipping frames
/// whose symbol starts with any of `skip`.
pub fn signature(c: &Crash, depth: usize, skip: &[String]) -> String {
    let frames: Vec<String> = c
        .frames
        .iter()
        .filter(|f| {
            f.symbol
                .as_deref()
                .is_none_or(|s| !skip.iter().any(|p| s.starts_with(p.as_str())))
        })
        .take(depth)
        .map(|f| f.symbol.clone().unwrap_or_else(|| "??".into()))
        .collect();
    if frames.is_empty() {
        "<empty stack>".into()
    } else {
        frames.join(" | ")
    }
}

/// Groups crashes into buckets, sorted by count desc then signature.
pub fn bucket(crashes: &[Crash], depth: usize, skip: &[String]) -> Vec<Bucket> {
    let mut map: BTreeMap<String, Bucket> = BTreeMap::new();
    for c in crashes {
        let sig = signature(c, depth, skip);
        let b = map.entry(sig.clone()).or_insert_with(|| Bucket {
            hash: hex64(hash64(sig.as_bytes()))[..8].to_string(),
            signature: sig,
            count: 0,
            crashes: Vec::new(),
            reasons: Vec::new(),
        });
        b.count += 1;
        b.crashes.push(c.id.clone());
        if !c.reason.is_empty() && !b.reasons.contains(&c.reason) {
            b.reasons.push(c.reason.clone());
        }
    }
    let mut v: Vec<Bucket> = map.into_values().collect();
    v.sort_by(|a, b| b.count.cmp(&a.count).then(a.signature.cmp(&b.signature)));
    v
}

/// Renders the symbolized log.
pub fn render_crashes(crashes: &[Crash]) -> String {
    let mut s = String::new();
    for c in crashes {
        s.push_str(&format!("=== CRASH {} === {}\n", c.id, c.reason));
        for f in &c.frames {
            match &f.symbol {
                Some(sym) => s.push_str(&format!(
                    "  #{:<2} {:#018x} {}+{:#x}{}\n",
                    f.index,
                    f.raw,
                    sym,
                    f.offset,
                    f.object
                        .as_ref()
                        .map(|o| format!(" [{o}]"))
                        .unwrap_or_default()
                )),
                None => s.push_str(&format!("  #{:<2} {:#018x} ??\n", f.index, f.raw)),
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = "image game.exe base 0x1000\n\
        0x1000 0x100 main main.obj\n\
        0x1100 0x80 Game::Update(float) game.obj\n\
        0x1200 0x40 abort\n";

    #[test]
    fn map_lookup_binary_search() {
        let m = SymbolMap::parse(MAP).unwrap();
        assert_eq!(m.base, Some(0x1000));
        assert_eq!(m.lookup(0x1010).unwrap().0.name, "main");
        let (s, off) = m.lookup(0x1150).unwrap();
        assert_eq!((s.name.as_str(), off), ("Game::Update(float)", 0x50));
        assert!(m.lookup(0x1190).is_none(), "gap between symbols");
        assert!(m.lookup(0x10).is_none());
        assert!(SymbolMap::parse("0x10 0x20 a\n0x20 0x10 b\n").is_err());
    }

    #[test]
    fn rebases_and_buckets() {
        let m = SymbolMap::parse(MAP).unwrap();
        let log =
            "=== CRASH a ===\nreason: AV\nload_base: 0x50000\n#0 0x50200\n#1 0x50110\n#2 0x50004\n\
                   === CRASH b ===\nreason: AV\nload_base: 0x60000\n#0 0x60110\n#1 0x60008\n\
                   === CRASH c ===\n#0 0x9999\n";
        let mut crashes = parse_crash_log(log).unwrap();
        assert_eq!(crashes.len(), 3);
        let (ok, bad) = symbolize(&m, &mut crashes);
        assert_eq!((ok, bad), (5, 1));
        let skip = vec!["abort".to_string()];
        let b = bucket(&crashes, 2, &skip);
        assert_eq!(b[0].count, 2);
        assert_eq!(b[0].signature, "Game::Update(float) | main");
        assert_eq!(b[1].signature, "??");
        assert!(render_crashes(&crashes).contains("main+0x4"));
    }
}
