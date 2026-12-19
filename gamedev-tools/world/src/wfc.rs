//! Wave function collapse (simple tiled model) with bounded backtracking and restarts.
//!
//! Tileset TOML:
//! ```toml
//! [[tile]]
//! name = "grass"
//! glyph = "."
//! weight = 4.0
//!
//! [[rule]]
//! a = "grass"
//! b = "sand"
//! dir = "any"   # any | horizontal | vertical | right | down
//! ```
//! `right` means `b` may be immediately right of `a`; `down` means `b` may be below `a`.
//! Rules are always closed symmetrically (if b is right of a then a is left of b).

use crate::common::{Grid, Rng, WorldError};
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, VecDeque};

#[derive(Debug, Clone, Deserialize)]
pub struct TileDef {
    pub name: String,
    pub glyph: char,
    #[serde(default = "one")]
    pub weight: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuleDef {
    pub a: String,
    pub b: String,
    #[serde(default = "any_dir")]
    pub dir: String,
}

fn any_dir() -> String {
    "any".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct TilesetFile {
    #[serde(rename = "tile")]
    pub tiles: Vec<TileDef>,
    #[serde(rename = "rule", default)]
    pub rules: Vec<RuleDef>,
}

/// Direction indices: 0 = right (+x), 1 = left, 2 = down (+y), 3 = up.
const DIRS: [(i64, i64); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
const OPP: [usize; 4] = [1, 0, 3, 2];

#[derive(Debug, Clone)]
pub struct Tileset {
    pub tiles: Vec<TileDef>,
    /// allowed[d][t] = bitmask of tiles allowed in direction d of tile t.
    pub allowed: [Vec<u64>; 4],
}

impl Tileset {
    pub fn from_toml(text: &str) -> Result<Self, WorldError> {
        let f: TilesetFile = toml::from_str(text).map_err(|e| WorldError::Parse(e.to_string()))?;
        Self::build(f)
    }

    pub fn build(f: TilesetFile) -> Result<Self, WorldError> {
        let n = f.tiles.len();
        if n == 0 || n > 64 {
            return Err(WorldError::Invalid(format!(
                "tileset must have 1..=64 tiles, got {n}"
            )));
        }
        for t in &f.tiles {
            if t.weight.is_nan() || t.weight <= 0.0 {
                return Err(WorldError::Invalid(format!(
                    "tile '{}' has non-positive weight",
                    t.name
                )));
            }
        }
        let id = |name: &str| -> Result<usize, WorldError> {
            f.tiles.iter().position(|t| t.name == name).ok_or_else(|| {
                WorldError::Invalid(format!("rule references unknown tile '{name}'"))
            })
        };
        let mut allowed: [Vec<u64>; 4] = std::array::from_fn(|_| vec![0u64; n]);
        for r in &f.rules {
            let (a, b) = (id(&r.a)?, id(&r.b)?);
            let dirs: &[usize] = match r.dir.as_str() {
                "any" => &[0, 1, 2, 3],
                "horizontal" => &[0, 1],
                "vertical" => &[2, 3],
                "right" => &[0],
                "down" => &[2],
                other => return Err(WorldError::Invalid(format!("unknown rule dir '{other}'"))),
            };
            for &d in dirs {
                allowed[d][a] |= 1 << b;
                allowed[OPP[d]][b] |= 1 << a;
            }
        }
        Ok(Tileset {
            tiles: f.tiles,
            allowed,
        })
    }

    fn full(&self) -> u64 {
        if self.tiles.len() == 64 {
            u64::MAX
        } else {
            (1u64 << self.tiles.len()) - 1
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WfcStats {
    pub attempts: usize,
    pub backtracks: usize,
    pub contradictions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WfcResult {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    pub tiles: Vec<Vec<String>>,
    pub stats: WfcStats,
    #[serde(skip)]
    pub grid: Grid<usize>,
}

/// Heap entry for the lowest-entropy cell: ordered by (entropy + jitter, cell index), so
/// the minimum is exactly what a first-index-wins linear scan would pick.
#[derive(Debug, Clone, Copy)]
struct Cand {
    key: f64,
    cell: usize,
    mask: u64,
}

impl PartialEq for Cand {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o).is_eq()
    }
}
impl Eq for Cand {}
impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Cand {
    /// Reversed so `BinaryHeap` (a max-heap) pops the smallest key, then smallest index.
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.key
            .total_cmp(&self.key)
            .then_with(|| o.cell.cmp(&self.cell))
    }
}

/// Mutable WFC state: the wave plus an undo trail (replacing full-wave snapshots) and a
/// lazily-invalidated min-heap of undecided cells keyed by entropy.
struct State<'a> {
    ts: &'a Tileset,
    w: usize,
    h: usize,
    wave: Vec<u64>,
    /// `w_ln_w[t] = weight * ln(weight)`, precomputed per tile.
    w_ln_w: Vec<f64>,
    weight: Vec<f64>,
    jitter: Vec<f64>,
    /// Undo log of (cell, previous mask); `trail_base` is the absolute index of `trail[0]`.
    trail: Vec<(usize, u64)>,
    trail_base: usize,
    heap: BinaryHeap<Cand>,
    /// Cells changed since the last [`State::flush`], deduplicated by a generation stamp.
    dirty: Vec<usize>,
    dirty_stamp: Vec<u32>,
    dirty_gen: u32,
    /// For small tilesets (<= `TABLE_TILES` tiles): `support[d << tiles | mask]` and
    /// `entropy[mask]`, precomputed with the same operations as the bit loops.
    support_table: Vec<u64>,
    entropy_table: Vec<f64>,
    tiles: usize,
    /// Candidates as of the start of the attempt, sorted ascending: cells still holding
    /// their starting mask are served from here (via `cursor`) instead of the heap, which
    /// then only holds cells changed since — a much smaller frontier.
    initial: Vec<Cand>,
    cursor: usize,
}

/// Tilesets up to this size get precomputed support / entropy tables.
const TABLE_TILES: usize = 10;

impl State<'_> {
    fn build_tables(&mut self) {
        if self.tiles > TABLE_TILES {
            return;
        }
        let masks = 1usize << self.tiles;
        self.entropy_table = (0..masks as u64).map(|m| self.entropy_raw(m)).collect();
        self.support_table = (0..4)
            .flat_map(|d| (0..masks as u64).map(move |m| (d, m)))
            .map(|(d, m)| self.support_raw(d, m))
            .collect();
    }

    #[inline]
    fn support_raw(&self, d: usize, here: u64) -> u64 {
        let allowed = &self.ts.allowed[d];
        let mut support = 0u64;
        let mut bits = here;
        while bits != 0 {
            let t = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            support |= allowed[t];
        }
        support
    }

    #[inline]
    fn support(&self, d: usize, here: u64) -> u64 {
        if self.support_table.is_empty() {
            self.support_raw(d, here)
        } else {
            self.support_table[(d << self.tiles) | here as usize]
        }
    }

    #[inline]
    fn entropy(&self, mask: u64) -> f64 {
        if self.entropy_table.is_empty() {
            self.entropy_raw(mask)
        } else {
            self.entropy_table[mask as usize]
        }
    }

    fn entropy_raw(&self, mask: u64) -> f64 {
        let (mut sw, mut swl) = (0.0, 0.0);
        let mut bits = mask;
        while bits != 0 {
            let t = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            sw += self.weight[t];
            swl += self.w_ln_w[t];
        }
        sw.ln() - swl / sw
    }

    /// Queue `cell` as a candidate if it is undecided; values the original linear scan
    /// could never select (NaN or >= f64::MAX) are skipped.
    #[inline]
    fn offer(&mut self, cell: usize) {
        let mask = self.wave[cell];
        if mask.count_ones() > 1 {
            let key = self.entropy(mask) + self.jitter[cell];
            if key < f64::MAX {
                self.heap.push(Cand { key, cell, mask });
            }
        }
    }

    #[inline]
    fn mark(&mut self, cell: usize) {
        if self.dirty_stamp[cell] != self.dirty_gen {
            self.dirty_stamp[cell] = self.dirty_gen;
            self.dirty.push(cell);
        }
    }

    /// Offer every cell changed since the last flush, once, with its current mask.
    fn flush(&mut self) {
        let mut dirty = std::mem::take(&mut self.dirty);
        for &c in &dirty {
            self.offer(c);
        }
        dirty.clear();
        self.dirty = dirty;
        self.next_gen();
    }

    fn next_gen(&mut self) {
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        if self.dirty_gen == 0 {
            self.dirty_stamp.iter_mut().for_each(|s| *s = 0);
            self.dirty_gen = 1;
        }
    }

    #[inline]
    fn set(&mut self, cell: usize, mask: u64) {
        self.trail.push((cell, self.wave[cell]));
        self.wave[cell] = mask;
        self.mark(cell);
    }

    fn trail_pos(&self) -> usize {
        self.trail_base + self.trail.len()
    }

    fn undo_to(&mut self, pos: usize) {
        while self.trail_pos() > pos {
            let (cell, old) = self.trail.pop().expect("trail position in range");
            self.wave[cell] = old;
            self.mark(cell);
        }
    }

    /// Forget undo entries older than `pos` (no snapshot needs them any more).
    fn forget_before(&mut self, pos: usize) {
        let k = pos - self.trail_base;
        if k > 0 && k * 2 >= self.trail.len() {
            self.trail.drain(..k);
            self.trail_base = pos;
        }
    }

    /// Pop the lowest-entropy undecided cell, discarding stale entries.
    fn observe(&mut self) -> Option<usize> {
        self.flush();
        // Any cell that changed since the attempt started was offered to the heap (with its
        // current mask), so a stale `initial` entry can simply be skipped for good.
        while self
            .initial
            .get(self.cursor)
            .is_some_and(|c| self.wave[c.cell] != c.mask)
        {
            self.cursor += 1;
        }
        while self
            .heap
            .peek()
            .is_some_and(|c| self.wave[c.cell] != c.mask)
        {
            self.heap.pop();
        }
        // `Cand`'s order is reversed (max-heap), so "greater" means smaller key.
        match (self.initial.get(self.cursor), self.heap.peek()) {
            (Some(a), Some(b)) if b > a => self.heap.pop().map(|c| c.cell),
            (Some(a), _) => {
                self.cursor += 1;
                Some(a.cell)
            }
            (None, Some(_)) => self.heap.pop().map(|c| c.cell),
            (None, None) => None,
        }
    }

    /// Remove impossible options starting from the cells in `stack`. Returns false on
    /// contradiction.
    fn propagate(&mut self, stack: &mut Vec<usize>) -> bool {
        let (w, h) = (self.w, self.h);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            let here = self.wave[i];
            for (d, &(ox, oy)) in DIRS.iter().enumerate() {
                let j = match (ox, oy) {
                    (1, _) if x + 1 < w => i + 1,
                    (-1, _) if x > 0 => i - 1,
                    (_, 1) if y + 1 < h => i + w,
                    (_, -1) if y > 0 => i - w,
                    _ => continue,
                };
                let support = self.support(d, here);
                let cur = self.wave[j];
                let next = cur & support;
                if next != cur {
                    if next == 0 {
                        return false;
                    }
                    self.set(j, next);
                    stack.push(j);
                }
            }
        }
        true
    }
}

fn pick_weighted(ts: &Tileset, mask: u64, rng: &mut Rng) -> usize {
    let mut total = 0.0;
    let mut bits = mask;
    while bits != 0 {
        let t = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        total += ts.tiles[t].weight;
    }
    let mut r = rng.f64() * total;
    let mut bits = mask;
    let mut last = 0;
    while bits != 0 {
        let t = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        last = t;
        r -= ts.tiles[t].weight;
        if r < 0.0 {
            return t;
        }
    }
    last
}

/// Run WFC. `max_attempts` restarts, each allowing up to `max_backtracks` undo steps
/// using a bounded history of `history` snapshots.
pub fn solve(
    ts: &Tileset,
    w: usize,
    h: usize,
    seed: u64,
    max_attempts: usize,
    max_backtracks: usize,
) -> Result<WfcResult, WfcStats> {
    const HISTORY: usize = 48;
    let mut rng = Rng::new(seed);
    let n = w * h;
    let mut stats = WfcStats {
        attempts: 0,
        backtracks: 0,
        contradictions: 0,
    };
    let weight: Vec<f64> = ts.tiles.iter().map(|t| t.weight).collect();
    let mut st = State {
        ts,
        w,
        h,
        wave: vec![0u64; n],
        w_ln_w: weight.iter().map(|&wt| wt * wt.ln()).collect(),
        weight,
        // Per-cell tiny noise for entropy tie-breaking, fixed per attempt.
        jitter: vec![0.0f64; n],
        trail: Vec::new(),
        trail_base: 0,
        heap: BinaryHeap::new(),
        dirty: Vec::new(),
        dirty_stamp: vec![0; n],
        dirty_gen: 1,
        support_table: Vec::new(),
        entropy_table: Vec::new(),
        tiles: ts.tiles.len(),
        initial: Vec::new(),
        cursor: 0,
    };
    st.build_tables();
    let mut stack: Vec<usize> = Vec::with_capacity(n);
    // Snapshot history: (undo-trail position, cell, chosen tile). Restoring a snapshot
    // rewinds the trail, which yields exactly the wave as it was when it was taken.
    let mut history: VecDeque<(usize, usize, usize)> = VecDeque::with_capacity(HISTORY);
    'attempt: for _ in 0..max_attempts.max(1) {
        stats.attempts += 1;
        let mut backtracks_here = 0;
        let full = ts.full();
        st.wave.iter_mut().for_each(|c| *c = full);
        st.jitter.iter_mut().for_each(|j| *j = rng.f64() * 1e-6);
        history.clear();
        // Initial propagation catches tiles with no support at all (e.g. borders).
        stack.clear();
        stack.extend(0..n);
        let ok = st.propagate(&mut stack);
        st.trail_base += st.trail.len();
        st.trail.clear();
        st.heap.clear();
        st.dirty.clear();
        st.next_gen();
        if !ok {
            stats.contradictions += 1;
            continue 'attempt;
        }
        for i in 0..n {
            st.offer(i);
        }
        let mut initial = std::mem::take(&mut st.heap).into_vec();
        // Descending by `Cand` order == ascending (key, cell).
        initial.sort_unstable_by(|a, b| b.cmp(a));
        st.initial = initial;
        st.cursor = 0;
        loop {
            // Observe: lowest-entropy undecided cell.
            let Some(best) = st.observe() else {
                let grid = Grid {
                    w,
                    h,
                    data: st
                        .wave
                        .iter()
                        .map(|m| m.trailing_zeros() as usize)
                        .collect(),
                };
                let tiles = (0..h)
                    .map(|y| {
                        (0..w)
                            .map(|x| ts.tiles[*grid.get(x, y)].name.clone())
                            .collect()
                    })
                    .collect();
                return Ok(WfcResult {
                    width: w,
                    height: h,
                    seed,
                    tiles,
                    stats,
                    grid,
                });
            };
            let choice = pick_weighted(ts, st.wave[best], &mut rng);
            if history.len() == HISTORY {
                history.pop_front();
                if let Some(&(pos, _, _)) = history.front() {
                    st.forget_before(pos);
                }
            }
            history.push_back((st.trail_pos(), best, choice));
            st.set(best, 1 << choice);
            stack.clear();
            stack.push(best);
            let mut ok = st.propagate(&mut stack);
            // Backtrack: restore snapshot, ban the failed choice, re-propagate.
            while !ok {
                stats.contradictions += 1;
                backtracks_here += 1;
                stats.backtracks += 1;
                if backtracks_here > max_backtracks {
                    continue 'attempt;
                }
                let Some((pos, cell, tile)) = history.pop_back() else {
                    continue 'attempt;
                };
                st.undo_to(pos);
                if history.is_empty() {
                    st.trail_base += st.trail.len();
                    st.trail.clear();
                }
                let banned = st.wave[cell] & !(1u64 << tile);
                st.set(cell, banned);
                if banned == 0 {
                    continue;
                }
                stack.clear();
                stack.push(cell);
                ok = st.propagate(&mut stack);
            }
        }
    }
    Err(stats)
}

/// Render a solved grid with tile glyphs.
pub fn render(ts: &Tileset, r: &WfcResult) -> String {
    let mut s = String::with_capacity((r.width + 1) * r.height);
    for y in 0..r.height {
        for x in 0..r.width {
            s.push(ts.tiles[*r.grid.get(x, y)].glyph);
        }
        s.push('\n');
    }
    s
}

/// Check every adjacent pair in a solved grid obeys the rules.
pub fn verify(ts: &Tileset, g: &Grid<usize>) -> bool {
    for y in 0..g.h {
        for x in 0..g.w {
            let t = *g.get(x, y);
            if x + 1 < g.w && ts.allowed[0][t] & (1 << *g.get(x + 1, y)) == 0 {
                return false;
            }
            if y + 1 < g.h && ts.allowed[2][t] & (1 << *g.get(x, y + 1)) == 0 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const COAST: &str = r#"
[[tile]]
name = "water"
glyph = "~"
weight = 3
[[tile]]
name = "sand"
glyph = ":"
[[tile]]
name = "grass"
glyph = "."
weight = 2
[[rule]]
a = "water"
b = "water"
[[rule]]
a = "water"
b = "sand"
[[rule]]
a = "sand"
b = "sand"
[[rule]]
a = "sand"
b = "grass"
[[rule]]
a = "grass"
b = "grass"
"#;

    #[test]
    fn solves_and_respects_rules() {
        let ts = Tileset::from_toml(COAST).unwrap();
        let r = solve(&ts, 24, 16, 3, 5, 200).unwrap();
        assert!(verify(&ts, &r.grid));
        let r2 = solve(&ts, 24, 16, 3, 5, 200).unwrap();
        assert_eq!(render(&ts, &r), render(&ts, &r2));
    }

    #[test]
    fn detects_impossible_tileset() {
        let text = r#"
[[tile]]
name = "a"
glyph = "a"
[[tile]]
name = "b"
glyph = "b"
[[rule]]
a = "a"
b = "b"
dir = "horizontal"
"#;
        let ts = Tileset::from_toml(text).unwrap();
        let err = solve(&ts, 4, 4, 1, 3, 10).unwrap_err();
        assert!(err.contradictions > 0);
    }

    #[test]
    fn unknown_tile_rejected() {
        let text = "[[tile]]\nname='a'\nglyph='a'\n[[rule]]\na='a'\nb='zzz'\n";
        assert!(Tileset::from_toml(text).is_err());
    }
}
