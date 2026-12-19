//! Shared building blocks: grid maps (ASCII / MovingAI / JSON), a seeded RNG,
//! the crate error type and small CLI helpers used by every binary.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Errors produced by the library. Binaries wrap these with `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse error in {context}: {msg}")]
    Parse { context: String, msg: String },
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, AiError>;

pub fn parse_err(context: impl Into<String>, msg: impl ToString) -> AiError {
    AiError::Parse {
        context: context.into(),
        msg: msg.to_string(),
    }
}

/// Reads a whole file, mapping the IO error to [`AiError::Io`].
pub fn read_file(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| AiError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Parses a JSON file into `T`.
pub fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = read_file(path)?;
    serde_json::from_str(&text).map_err(|e| parse_err(path.display().to_string(), e))
}

/// Parses a TOML file into `T`.
pub fn load_toml<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = read_file(path)?;
    toml::from_str(&text).map_err(|e| parse_err(path.display().to_string(), e))
}

/// Resolves `rel` against the directory containing `base` (used for map paths in scenario files).
pub fn resolve_relative(base: &Path, rel: &str) -> std::path::PathBuf {
    let p = Path::new(rel);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    base.parent().unwrap_or(Path::new(".")).join(p)
}

/// SplitMix64: tiny, fast, fully deterministic PRNG (no external `rand`).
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
    /// Uniform float in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
    /// Uniform integer in [0, n). `n` must be > 0.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next_u64() as u128 * n as u128) >> 64) as usize
    }
    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

pub const SQRT2: f64 = std::f64::consts::SQRT_2;

/// 8 neighbour offsets: 4 orthogonal first, then 4 diagonal.
pub const DIRS8: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

/// A tile grid. `cost[i] == 0` means blocked; otherwise the cost of entering the tile.
#[derive(Debug, Clone)]
pub struct Grid {
    pub width: usize,
    pub height: usize,
    pub cost: Vec<u8>,
    /// Marker letters found in the map (e.g. `S`, `G`, `A`), in row-major order.
    pub markers: BTreeMap<char, Vec<(usize, usize)>>,
}

#[derive(Debug, Deserialize, Serialize)]
struct JsonMap {
    #[serde(default)]
    rows: Vec<String>,
    #[serde(default)]
    costs: Vec<Vec<u8>>,
}

impl Grid {
    pub fn new(width: usize, height: usize, fill: u8) -> Self {
        Grid {
            width,
            height,
            cost: vec![fill; width * height],
            markers: BTreeMap::new(),
        }
    }

    /// Loads `.json` maps (`{"rows": [...]}` or `{"costs": [[...]]}`), MovingAI `.map`
    /// files (`type octile` header) or plain ASCII maps.
    pub fn load(path: &Path) -> Result<Grid> {
        let text = read_file(path)?;
        let ctx = path.display().to_string();
        if path.extension().is_some_and(|e| e == "json") {
            let m: JsonMap = serde_json::from_str(&text).map_err(|e| parse_err(&ctx, e))?;
            if !m.costs.is_empty() {
                return Grid::from_costs(&m.costs).map_err(|e| parse_err(&ctx, e));
            }
            let rows: Vec<&str> = m.rows.iter().map(|s| s.as_str()).collect();
            return Grid::from_rows(&rows, false).map_err(|e| parse_err(&ctx, e));
        }
        Grid::parse(&text).map_err(|e| parse_err(&ctx, e))
    }

    /// Parses ASCII text; detects the MovingAI benchmark header automatically.
    pub fn parse(text: &str) -> std::result::Result<Grid, String> {
        let lines: Vec<&str> = text.lines().collect();
        if lines.first().is_some_and(|l| l.trim().starts_with("type ")) {
            let start = lines
                .iter()
                .position(|l| l.trim() == "map")
                .ok_or("MovingAI map without 'map' line")?;
            return Grid::from_rows(&lines[start + 1..], true);
        }
        let rows: Vec<&str> = lines
            .into_iter()
            .filter(|l| !l.starts_with(';'))
            .collect::<Vec<_>>();
        let mut end = rows.len();
        while end > 0 && rows[end - 1].trim().is_empty() {
            end -= 1;
        }
        Grid::from_rows(&rows[..end], false)
    }

    fn from_costs(costs: &[Vec<u8>]) -> std::result::Result<Grid, String> {
        let h = costs.len();
        let w = costs.iter().map(|r| r.len()).max().unwrap_or(0);
        if w == 0 || h == 0 {
            return Err("empty map".into());
        }
        let mut g = Grid::new(w, h, 0);
        for (y, row) in costs.iter().enumerate() {
            for (x, &c) in row.iter().enumerate() {
                g.cost[y * w + x] = c;
            }
        }
        Ok(g)
    }

    /// Legend (plain ASCII): `.` / space-free floor = 1, `,` = 2, `~` = 5, `1`-`9` = that cost,
    /// `#` `@` `T` `X` `O` `W` = blocked, other letters = floor with a marker.
    /// MovingAI legend: `.` `G` = 1, `S` = 2 (swamp), `W` = blocked (water), `@` `O` `T` = blocked.
    pub fn from_rows(rows: &[&str], moving_ai: bool) -> std::result::Result<Grid, String> {
        let h = rows.len();
        let w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
        if w == 0 || h == 0 {
            return Err("empty map".into());
        }
        let mut g = Grid::new(w, h, 0);
        for (y, row) in rows.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                let c = if moving_ai {
                    match ch {
                        '.' | 'G' => 1,
                        'S' => 2,
                        '@' | 'O' | 'T' | 'W' => 0,
                        other => return Err(format!("unknown MovingAI tile {other:?} at {x},{y}")),
                    }
                } else {
                    match ch {
                        '.' => 1,
                        ',' => 2,
                        '~' => 5,
                        '1'..='9' => ch as u8 - b'0',
                        '#' | '@' | 'T' | 'X' | 'O' | 'W' | ' ' => 0,
                        c if c.is_ascii_alphabetic() => {
                            g.markers.entry(c).or_default().push((x, y));
                            1
                        }
                        other => return Err(format!("unknown tile {other:?} at {x},{y}")),
                    }
                };
                g.cost[y * w + x] = c;
            }
        }
        Ok(g)
    }

    #[inline]
    pub fn idx(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }
    #[inline]
    pub fn xy(&self, i: usize) -> (usize, usize) {
        (i % self.width, i / self.width)
    }
    #[inline]
    pub fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height
    }
    /// Walkable test that treats out-of-bounds as blocked.
    #[inline]
    pub fn open(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y) && self.cost[y as usize * self.width + x as usize] != 0
    }
    pub fn walkable_count(&self) -> usize {
        self.cost.iter().filter(|&&c| c != 0).count()
    }
    pub fn is_uniform(&self) -> bool {
        self.cost.iter().all(|&c| c <= 1)
    }
    pub fn min_cost(&self) -> u8 {
        self.cost
            .iter()
            .copied()
            .filter(|&c| c != 0)
            .min()
            .unwrap_or(1)
    }
    /// First position of a marker letter.
    pub fn marker(&self, c: char) -> Option<(usize, usize)> {
        self.markers.get(&c).and_then(|v| v.first().copied())
    }

    /// Calls `f(nx, ny, step_len)` for every legal move out of (x, y).
    /// Diagonals are only allowed when both orthogonal tiles are open (no corner cutting).
    #[inline]
    pub fn for_each_neighbor(
        &self,
        x: usize,
        y: usize,
        eight: bool,
        mut f: impl FnMut(usize, usize, f64),
    ) {
        let (xi, yi) = (x as i32, y as i32);
        let n = if eight { 8 } else { 4 };
        for &(dx, dy) in &DIRS8[..n] {
            let (nx, ny) = (xi + dx, yi + dy);
            if !self.open(nx, ny) {
                continue;
            }
            if dx != 0 && dy != 0 {
                if !self.open(xi + dx, yi) || !self.open(xi, yi + dy) {
                    continue;
                }
                f(nx as usize, ny as usize, SQRT2);
            } else {
                f(nx as usize, ny as usize, 1.0);
            }
        }
    }

    /// Renders the grid back to ASCII (`#` blocked, `.` cost 1, digit otherwise).
    pub fn render_row(&self, y: usize) -> String {
        (0..self.width)
            .map(|x| match self.cost[self.idx(x, y)] {
                0 => '#',
                1 => '.',
                c => (b'0' + c.min(9)) as char,
            })
            .collect()
    }
}

/// Bit `k` of a neighbour mask is set when the move `DIRS8[k]` out of a cell is legal
/// (target open and, for diagonals, both orthogonal tiles open: no corner cutting).
/// Blocked cells get an empty mask. Matches [`Grid::for_each_neighbor`] exactly.
pub fn neighbor_masks(grid: &Grid, eight: bool) -> Vec<u8> {
    let mut out = vec![0u8; grid.width * grid.height];
    neighbor_masks_into(grid, eight, &mut out);
    out
}

/// [`neighbor_masks`] into a reusable buffer (resized to the grid).
pub fn neighbor_masks_into(grid: &Grid, eight: bool, out: &mut Vec<u8>) {
    let (w, h) = (grid.width, grid.height);
    out.clear();
    out.resize(w * h, 0);
    let n = if eight { 8 } else { 4 };
    for y in 0..h {
        let yi = y as i32;
        for x in 0..w {
            let i = y * w + x;
            if grid.cost[i] == 0 {
                continue;
            }
            let xi = x as i32;
            let mut m = 0u8;
            for (k, &(dx, dy)) in DIRS8[..n].iter().enumerate() {
                if !grid.open(xi + dx, yi + dy) {
                    continue;
                }
                if dx != 0 && dy != 0 && (!grid.open(xi + dx, yi) || !grid.open(xi, yi + dy)) {
                    continue;
                }
                m |= 1 << k;
            }
            out[i] = m;
        }
    }
}

/// FxHash-style hasher (rustc's multiply-rotate hash): much faster than SipHash for
/// small integer keys. Not DoS resistant; only used for internal tables whose
/// iteration order never reaches the output.
#[derive(Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(FX_SEED);
    }
}

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes([
                c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7],
            ]));
        }
        for &b in chunks.remainder() {
            self.add(b as u64);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_u128(&mut self, i: u128) {
        self.add(i as u64);
        self.add((i >> 64) as u64);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        // Fold a 64x64->128 multiply so high input bits reach the low (bucket) bits;
        // plain Fx clusters badly on bitboard-like keys.
        let m = (self.hash as u128).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (m as u64) ^ ((m >> 64) as u64)
    }
}

/// `BuildHasher` for [`FxHasher`].
pub type FxBuild = std::hash::BuildHasherDefault<FxHasher>;
/// `HashMap` with the fast [`FxHasher`].
pub type FxHashMap<K, V> = std::collections::HashMap<K, V, FxBuild>;
/// `HashSet` with the fast [`FxHasher`].
pub type FxHashSet<K> = std::collections::HashSet<K, FxBuild>;

/// Octile distance (8-connected heuristic).
#[inline]
pub fn octile(ax: usize, ay: usize, bx: usize, by: usize) -> f64 {
    let dx = ax.abs_diff(bx) as f64;
    let dy = ay.abs_diff(by) as f64;
    dx.max(dy) + (SQRT2 - 1.0) * dx.min(dy)
}

/// Parses `"x,y"` into a coordinate pair.
pub fn parse_xy(s: &str) -> std::result::Result<(usize, usize), String> {
    let (a, b) = s
        .split_once(',')
        .ok_or_else(|| format!("expected x,y but got {s:?}"))?;
    let x = a
        .trim()
        .parse()
        .map_err(|e| format!("bad x in {s:?}: {e}"))?;
    let y = b
        .trim()
        .parse()
        .map_err(|e| format!("bad y in {s:?}: {e}"))?;
    Ok((x, y))
}

/// Exit-code convention shared by every binary: 0 ok, 1 check failed, 2 usage/IO/parse error.
pub mod cli {
    use std::process::ExitCode;

    /// Outcome of a tool run that did not hit an IO/parse error.
    pub enum Outcome {
        Pass,
        Fail,
    }

    impl From<bool> for Outcome {
        fn from(ok: bool) -> Self {
            if ok {
                Outcome::Pass
            } else {
                Outcome::Fail
            }
        }
    }

    pub fn finish(r: anyhow::Result<Outcome>) -> ExitCode {
        match r {
            Ok(Outcome::Pass) => ExitCode::SUCCESS,
            Ok(Outcome::Fail) => ExitCode::from(1),
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::from(2)
            }
        }
    }

    /// Writes `text` to `path` (creating parent dirs) when given, else to stdout.
    pub fn emit(path: Option<&std::path::Path>, text: &str) -> anyhow::Result<()> {
        match path {
            Some(p) => {
                if let Some(dir) = p.parent() {
                    if !dir.as_os_str().is_empty() {
                        std::fs::create_dir_all(dir)?;
                    }
                }
                std::fs::write(p, text)?;
            }
            None => println!("{text}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ascii_with_markers_and_costs() {
        let g = Grid::parse("S.#\n.9G\n").unwrap();
        assert_eq!((g.width, g.height), (3, 2));
        assert_eq!(g.cost, vec![1, 1, 0, 1, 9, 1]);
        assert_eq!(g.marker('S'), Some((0, 0)));
        assert_eq!(g.marker('G'), Some((2, 1)));
    }

    #[test]
    fn parses_moving_ai() {
        let g = Grid::parse("type octile\nheight 2\nwidth 2\nmap\n.@\nGT\n").unwrap();
        assert_eq!(g.cost, vec![1, 0, 1, 0]);
        assert!(g.markers.is_empty());
    }

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            let v = a.below(10);
            assert_eq!(v, b.below(10));
            assert!(v < 10);
            let f = a.next_f64();
            b.next_f64();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn neighbor_masks_match_for_each_neighbor() {
        let g = Grid::parse("..#.\n.#..\n....\n#..9\n").unwrap();
        for eight in [false, true] {
            let masks = neighbor_masks(&g, eight);
            for y in 0..g.height {
                for x in 0..g.width {
                    let mut want = 0u8;
                    g.for_each_neighbor(x, y, eight, |nx, ny, _| {
                        let d = (nx as i32 - x as i32, ny as i32 - y as i32);
                        want |= 1 << DIRS8.iter().position(|&e| e == d).unwrap();
                    });
                    if g.cost[g.idx(x, y)] == 0 {
                        want = 0;
                    }
                    assert_eq!(masks[g.idx(x, y)], want, "{x},{y} eight={eight}");
                }
            }
        }
    }

    #[test]
    fn no_corner_cutting() {
        let g = Grid::parse("..\n#.\n").unwrap();
        let mut n = Vec::new();
        g.for_each_neighbor(1, 1, true, |x, y, _| n.push((x, y)));
        assert!(!n.contains(&(0, 0)));
        assert!(n.contains(&(1, 0)));
    }
}
