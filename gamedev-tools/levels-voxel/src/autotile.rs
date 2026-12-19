//! `lvx-autotile`: bitmask autotiling of an IntGrid plus an autotile rule validator.
//!
//! Modes:
//! * `wang16` — 4-bit edge mask (N=1, E=2, S=4, W=8), 16 tiles.
//! * `blob47` — 8-bit mask (N=1, NE=2, E=4, SE=8, S=16, SW=32, W=64, NW=128) where a corner
//!   bit only counts when both adjacent edges are set, which leaves 47 distinct masks.
//!
//! Rule files map mask keys to tile ids. Keys may be decimal (`"23"`), hex (`"0x17"`),
//! binary (`"0b10111"`) or neighbour names joined by `+`/`|` (`"N+NE+E"`, `"none"`). The
//! validator reports unknown modes, unparsable or out-of-range keys, unreachable
//! (non-canonical) blob masks, conflicting duplicates and missing masks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::common::{error_count, Grid, Issue, LvxError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Wang16,
    Blob47,
}

const BLOB_NAMES: [(&str, u16); 8] = [
    ("N", 1),
    ("NE", 2),
    ("E", 4),
    ("SE", 8),
    ("S", 16),
    ("SW", 32),
    ("W", 64),
    ("NW", 128),
];
const WANG_NAMES: [(&str, u16); 4] = [("N", 1), ("E", 2), ("S", 4), ("W", 8)];

/// Clear blob corner bits whose two adjacent edges are not both set.
pub const fn canonical_blob(m: u8) -> u8 {
    let (n, e, s, w) = (m & 1 != 0, m & 4 != 0, m & 16 != 0, m & 64 != 0);
    let mut out = m & (1 | 4 | 16 | 64);
    if n && e {
        out |= m & 2;
    }
    if s && e {
        out |= m & 8;
    }
    if s && w {
        out |= m & 32;
    }
    if n && w {
        out |= m & 128;
    }
    out
}

const BLOB_CANON: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = canonical_blob(i as u8);
        i += 1;
    }
    t
};

/// Every mask a grid can produce in this mode (16 or 47 values, ascending).
pub fn valid_masks(mode: Mode) -> Vec<u16> {
    match mode {
        Mode::Wang16 => (0..16).collect(),
        Mode::Blob47 => (0..256u16)
            .filter(|&m| BLOB_CANON[m as usize] as u16 == m)
            .collect(),
    }
}

/// On-disk rule file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleFile {
    pub mode: String,
    /// Cell values that count as this terrain.
    pub terrain: Vec<u32>,
    #[serde(default)]
    pub default: Option<u32>,
    pub tiles: BTreeMap<String, u32>,
}

/// Compiled rules: a direct mask → tile table.
#[derive(Debug, Clone)]
pub struct Rules {
    pub mode: Mode,
    pub terrain: Vec<u32>,
    pub table: [Option<u32>; 256],
}

/// Parse one mask key.
pub fn parse_key(key: &str, mode: Mode) -> std::result::Result<u16, String> {
    let k = key.trim();
    let num = if let Some(h) = k.strip_prefix("0x") {
        u16::from_str_radix(h, 16).ok()
    } else if let Some(b) = k.strip_prefix("0b") {
        u16::from_str_radix(b, 2).ok()
    } else {
        k.parse::<u16>().ok()
    };
    let m = match num {
        Some(m) => m,
        None if k.eq_ignore_ascii_case("none") => 0,
        None => {
            let names: &[(&str, u16)] = if mode == Mode::Blob47 {
                &BLOB_NAMES
            } else {
                &WANG_NAMES
            };
            let mut m = 0;
            for part in k.split(['+', '|']) {
                let p = part.trim().to_ascii_uppercase();
                let bit = names.iter().find(|(n, _)| *n == p).map(|(_, b)| *b);
                m |=
                    bit.ok_or_else(|| format!("unknown neighbour name {part:?} in key {key:?}"))?;
            }
            m
        }
    };
    let max = if mode == Mode::Blob47 { 255 } else { 15 };
    if m > max {
        return Err(format!(
            "key {key:?} = {m} exceeds the {max} maximum for this mode"
        ));
    }
    Ok(m)
}

/// Validate a rule file and compile it.
pub fn compile(rf: &RuleFile) -> (Option<Rules>, Vec<Issue>) {
    let mut issues = Vec::new();
    let mode = match rf.mode.as_str() {
        "wang16" | "16" => Mode::Wang16,
        "blob47" | "47" | "blob" => Mode::Blob47,
        other => {
            issues.push(Issue::error(
                "mode",
                format!("unknown mode {other:?} (wang16|blob47)"),
            ));
            return (None, issues);
        }
    };
    if rf.terrain.is_empty() {
        issues.push(Issue::error("terrain", "terrain value list is empty"));
    }
    let mut table: [Option<u32>; 256] = [None; 256];
    let mut source: [Option<&str>; 256] = [None; 256];
    for (key, &tile) in &rf.tiles {
        let m = match parse_key(key, mode) {
            Ok(m) => m as usize,
            Err(e) => {
                issues.push(Issue::error("bad-key", e));
                continue;
            }
        };
        if mode == Mode::Blob47 && BLOB_CANON[m] as usize != m {
            issues.push(Issue::warning(
                "unreachable-mask",
                format!("key {key:?} (mask {m}) has a corner bit without both edges; it can never match (canonical {})", BLOB_CANON[m]),
            ));
            continue;
        }
        match (table[m], source[m]) {
            (Some(t), Some(prev)) if t != tile => issues.push(Issue::error(
                "conflict",
                format!("mask {m}: key {prev:?} → tile {t} but key {key:?} → tile {tile}"),
            )),
            (Some(_), Some(prev)) => issues.push(Issue::warning(
                "duplicate",
                format!("mask {m} given twice ({prev:?}, {key:?})"),
            )),
            _ => {
                table[m] = Some(tile);
                source[m] = Some(key);
            }
        }
    }
    let missing: Vec<u16> = valid_masks(mode)
        .into_iter()
        .filter(|&m| table[m as usize].is_none())
        .collect();
    if !missing.is_empty() {
        let shown: Vec<String> = missing.iter().take(8).map(|m| m.to_string()).collect();
        let msg = format!(
            "{} of {} masks have no tile ({}{})",
            missing.len(),
            valid_masks(mode).len(),
            shown.join(", "),
            if missing.len() > 8 { ", …" } else { "" }
        );
        if rf.default.is_some() {
            issues.push(Issue::warning(
                "missing-mask",
                format!("{msg}; default tile used"),
            ));
        } else {
            issues.push(Issue::error("missing-mask", msg));
        }
    }
    if let Some(d) = rf.default {
        for m in &missing {
            table[*m as usize] = Some(d);
        }
    }
    let ok = error_count(&issues) == 0;
    (
        ok.then(|| Rules {
            mode,
            terrain: rf.terrain.clone(),
            table,
        }),
        issues,
    )
}

/// A complete template rule file (tile ids 0.. in mask order).
pub fn template(mode: Mode, terrain: u32) -> RuleFile {
    RuleFile {
        mode: if mode == Mode::Blob47 {
            "blob47".into()
        } else {
            "wang16".into()
        },
        terrain: vec![terrain],
        default: None,
        tiles: valid_masks(mode)
            .iter()
            .enumerate()
            .map(|(i, m)| (m.to_string(), i as u32))
            .collect(),
    }
}

/// Autotiling result: per-cell mask and tile (-1 = not terrain or unmatched).
#[derive(Debug, Serialize)]
pub struct Tiled {
    pub width: usize,
    pub height: usize,
    pub masks: Vec<u8>,
    pub tiles: Vec<i64>,
    pub terrain_cells: usize,
    pub unmatched: usize,
    pub distinct_masks: usize,
}

/// Compute masks and tiles. `edge_solid`: out-of-bounds neighbours count as terrain.
pub fn apply(grid: &Grid, rules: &Rules, edge_solid: bool) -> Tiled {
    let (w, h) = (grid.width, grid.height);
    let pw = w + 2;
    // Padded membership grid so the hot loop has no bounds checks per neighbour.
    let mut pad = vec![edge_solid as u8; pw * (h + 2)];
    let mut is_terrain = [false; 64];
    let small = rules.terrain.iter().all(|&t| t < 64);
    for &t in &rules.terrain {
        if t < 64 {
            is_terrain[t as usize] = true;
        }
    }
    let member = |c: u32| {
        if small {
            c < 64 && is_terrain[c as usize]
        } else {
            rules.terrain.contains(&c)
        }
    };
    for y in 0..h {
        let row = &grid.cells[y * w..(y + 1) * w];
        let dst = &mut pad[(y + 1) * pw + 1..(y + 1) * pw + 1 + w];
        for (d, &c) in dst.iter_mut().zip(row) {
            *d = member(c) as u8;
        }
    }
    let mut masks = vec![0u8; w * h];
    let mut tiles = vec![-1i64; w * h];
    let mut seen = [false; 256];
    let (mut terrain_cells, mut unmatched) = (0, 0);
    for y in 0..h {
        let up = &pad[y * pw..(y + 1) * pw];
        let mid = &pad[(y + 1) * pw..(y + 2) * pw];
        let dn = &pad[(y + 2) * pw..(y + 3) * pw];
        for x in 0..w {
            if mid[x + 1] == 0 {
                continue;
            }
            terrain_cells += 1;
            let m = match rules.mode {
                Mode::Wang16 => up[x + 1] | mid[x + 2] << 1 | dn[x + 1] << 2 | mid[x] << 3,
                Mode::Blob47 => {
                    BLOB_CANON[(up[x + 1]
                        | up[x + 2] << 1
                        | mid[x + 2] << 2
                        | dn[x + 2] << 3
                        | dn[x + 1] << 4
                        | dn[x] << 5
                        | mid[x] << 6
                        | up[x] << 7) as usize]
                }
            };
            let i = y * w + x;
            masks[i] = m;
            seen[m as usize] = true;
            match rules.table[m as usize] {
                Some(t) => tiles[i] = t as i64,
                None => unmatched += 1,
            }
        }
    }
    Tiled {
        width: w,
        height: h,
        masks,
        tiles,
        terrain_cells,
        unmatched,
        distinct_masks: seen.iter().filter(|&&s| s).count(),
    }
}

/// Load a grid: `.txt` ASCII (`#` = 1, `.`/space = 0, digits = value) or any level JSON
/// understood by `lvx-convert` (layer chosen by name, else the first grid layer).
pub fn load_grid(path: &std::path::Path, layer: Option<&str>) -> Result<Grid> {
    let text = crate::common::read_text(path)?;
    if path.extension().is_some_and(|e| e == "txt") {
        let mut legend = vec![('#', 1), ('.', 0), (' ', 0)];
        for d in 0..10u32 {
            legend.push((char::from_digit(d, 10).unwrap_or('0'), d));
        }
        return Grid::from_ascii(&text, &legend);
    }
    let lvl = crate::convert::load_any(&text, None, None, "level")?;
    for l in &lvl.layers {
        if let crate::convert::Layer::Grid { name, cells } = l {
            if layer.is_none_or(|n| n == name) {
                return Ok(Grid {
                    width: lvl.width as usize,
                    height: lvl.height as usize,
                    cells: cells.clone(),
                });
            }
        }
    }
    Err(LvxError::Invalid(format!(
        "no grid layer {:?}",
        layer.unwrap_or("(any)")
    )))
}

/// Preview PNG: each cell becomes a 3×3 block showing which neighbours joined.
pub fn preview_rgb(t: &Tiled, mode: Mode) -> (u32, u32, Vec<u8>) {
    let (w, h) = (t.width * 3, t.height * 3);
    let mut rgb = vec![24u8; w * h * 3];
    let offs: &[(usize, usize, u8)] = match mode {
        Mode::Wang16 => &[(1, 0, 1), (2, 1, 2), (1, 2, 4), (0, 1, 8)],
        Mode::Blob47 => &[
            (1, 0, 1),
            (2, 0, 2),
            (2, 1, 4),
            (2, 2, 8),
            (1, 2, 16),
            (0, 2, 32),
            (0, 1, 64),
            (0, 0, 128),
        ],
    };
    for cy in 0..t.height {
        for cx in 0..t.width {
            let i = cy * t.width + cx;
            if t.tiles[i] < 0 && t.masks[i] == 0 && t.unmatched == 0 {
                continue;
            }
            let mut put = |dx: usize, dy: usize, c: [u8; 3]| {
                let p = ((cy * 3 + dy) * w + cx * 3 + dx) * 3;
                rgb[p..p + 3].copy_from_slice(&c);
            };
            if t.tiles[i] >= 0 {
                put(1, 1, [230, 200, 90]);
                for &(dx, dy, bit) in offs {
                    if t.masks[i] & bit != 0 {
                        put(dx, dy, [150, 120, 60]);
                    }
                }
            }
        }
    }
    (w as u32, h as u32, rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_has_47_masks_and_template_validates() {
        assert_eq!(valid_masks(Mode::Blob47).len(), 47);
        let (rules, issues) = compile(&template(Mode::Blob47, 1));
        assert!(rules.is_some(), "{issues:?}");
        let g = Grid::from_ascii("...\n.#.\n...\n", &[('#', 1), ('.', 0)]).unwrap();
        let t = apply(&g, &rules.unwrap(), false);
        assert_eq!(t.masks[4], 0);
        assert_eq!(t.unmatched, 0);
        let g = Grid::from_ascii("###\n###\n###\n", &[('#', 1)]).unwrap();
        let (rules, _) = compile(&template(Mode::Blob47, 1));
        let t = apply(&g, &rules.unwrap(), false);
        assert_eq!(t.masks[4], 255);
        assert_eq!(t.masks[0], 4 | 8 | 16);
    }

    #[test]
    fn validator_reports_conflicts_missing_and_unreachable() {
        assert_eq!(parse_key("N+E", Mode::Wang16), Ok(3));
        assert_eq!(parse_key("0b101", Mode::Blob47), Ok(5));
        assert!(parse_key("16", Mode::Wang16).is_err());
        let mut rf = template(Mode::Wang16, 1);
        rf.tiles.insert("N+E".into(), 99); // mask 3 already mapped by "3" → conflict
        rf.tiles.remove("7");
        let (rules, issues) = compile(&rf);
        assert!(rules.is_none());
        let codes: Vec<_> = issues.iter().map(|i| i.code).collect();
        assert!(codes.contains(&"conflict") && codes.contains(&"missing-mask"));
        let mut rf = template(Mode::Blob47, 1);
        rf.tiles.insert("NE".into(), 5);
        let (_, issues) = compile(&rf);
        assert!(issues.iter().any(|i| i.code == "unreachable-mask"));
    }
}
