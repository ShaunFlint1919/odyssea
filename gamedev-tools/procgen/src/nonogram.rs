//! Nonogram (picross) generation with a DP line solver. A puzzle is accepted
//! only when pure line logic solves it, which also proves the solution unique.

use crate::rng::Rng;
use serde::{Deserialize, Serialize};

pub const UNKNOWN: u8 = 0;
pub const FILLED: u8 = 1;
pub const EMPTY: u8 = 2;

/// Row and column clues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clues {
    pub rows: Vec<Vec<usize>>,
    pub cols: Vec<Vec<usize>>,
}

/// Compute run-length clues of a line.
pub fn line_clue(line: impl Iterator<Item = bool>) -> Vec<usize> {
    let mut out = Vec::new();
    let mut run = 0;
    for f in line {
        if f {
            run += 1;
        } else if run > 0 {
            out.push(run);
            run = 0;
        }
    }
    if run > 0 {
        out.push(run);
    }
    out
}

/// Clues for a `w x h` boolean grid (row-major).
pub fn clues(grid: &[bool], w: usize, h: usize) -> Clues {
    Clues {
        rows: (0..h)
            .map(|y| line_clue((0..w).map(|x| grid[y * w + x])))
            .collect(),
        cols: (0..w)
            .map(|x| line_clue((0..h).map(|y| grid[y * w + x])))
            .collect(),
    }
}

/// Reusable scratch buffers for the line solver.
#[derive(Default)]
pub struct LineSolver {
    /// `fit[i][j]`: cells `i..` can hold clues `j..` (flattened `(n+1)*(k+1)`).
    fit: Vec<bool>,
    can_fill: Vec<bool>,
    can_empty: Vec<bool>,
    /// prefix count of cells known EMPTY (block can't cover them)
    empty_pre: Vec<usize>,
    reach: Vec<bool>,
    fill_diff: Vec<i32>,
    need: Vec<usize>,
    used: Vec<usize>,
}

impl LineSolver {
    /// Solve one line in place. Returns `None` on contradiction, otherwise the
    /// number of cells newly determined.
    ///
    /// Fully determined cells at either end of the line, up to the last
    /// EMPTY cell before the first (after the last) UNKNOWN, must hold the
    /// first (last) clues exactly; they are checked directly and only the
    /// undetermined middle goes through the DP. This gives exactly the same
    /// result as running the DP on the whole line, much faster on the
    /// nearly-solved lines that dominate late propagation.
    pub fn solve(&mut self, clue: &[usize], line: &mut [u8]) -> Option<usize> {
        let n = line.len();
        let Some(first_unknown) = line.iter().position(|&c| c == UNKNOWN) else {
            // Fully determined: consistent iff its runs are the clue.
            let mut j = 0;
            let mut run = 0;
            for &c in line.iter().chain(std::iter::once(&EMPTY)) {
                if c == FILLED {
                    run += 1;
                } else if run > 0 {
                    if clue.get(j) != Some(&run) {
                        return None;
                    }
                    j += 1;
                    run = 0;
                }
            }
            return (j == clue.len()).then_some(0);
        };
        let last_unknown = line
            .iter()
            .rposition(|&c| c == UNKNOWN)
            .unwrap_or(first_unknown);
        // Known prefix: runs closed by an EMPTY consume leading clues.
        let (mut lo, mut kj, mut run) = (0, 0, 0);
        for i in 0..first_unknown {
            if line[i] == FILLED {
                run += 1;
            } else {
                if run > 0 {
                    if clue.get(kj) != Some(&run) {
                        return None;
                    }
                    kj += 1;
                    run = 0;
                }
                lo = i + 1;
            }
        }
        // Known suffix, symmetric.
        let (mut hi, mut kh) = (n, clue.len());
        run = 0;
        for i in (last_unknown + 1..n).rev() {
            if line[i] == FILLED {
                run += 1;
            } else {
                if run > 0 {
                    if kh <= kj || clue[kh - 1] != run {
                        return None;
                    }
                    kh -= 1;
                    run = 0;
                }
                hi = i;
            }
        }
        if kj > kh {
            return None;
        }
        self.solve_dp(&clue[kj..kh], &mut line[lo..hi])
    }

    /// Full DP line solver over the whole of `line`.
    fn solve_dp(&mut self, clue: &[usize], line: &mut [u8]) -> Option<usize> {
        let n = line.len();
        let k = clue.len();
        let w = k + 1;
        self.fit.clear();
        self.fit.resize((n + 2) * w, false);
        self.empty_pre.clear();
        self.empty_pre.push(0);
        for &c in line.iter() {
            let last = *self.empty_pre.last().unwrap_or(&0);
            self.empty_pre.push(last + usize::from(c == EMPTY));
        }
        let no_empty = |pre: &[usize], a: usize, b: usize| pre[b] == pre[a];
        // need[j]: minimum cells clues j.. occupy. fit[i][j] is false
        // whenever need[j] > n - i, so those (i, j) are skipped (the table
        // starts all-false); likewise reach[i][j] needs clues ..j to fit in
        // i cells. Both bounds are exact, so results are unchanged.
        let need = &mut self.need;
        need.clear();
        need.resize(k + 1, 0);
        for j in (0..k).rev() {
            need[j] = need[j + 1] + clue[j] + usize::from(j + 1 < k);
        }
        // fit[n][k] = true; fit[i][k] = no FILLED in i..
        let mut jmin = k;
        for i in (0..=n).rev() {
            while jmin > 0 && need[jmin - 1] <= n - i {
                jmin -= 1;
            }
            for j in (jmin..=k).rev() {
                let v = if j == k {
                    i == n || (line[i] != FILLED && self.fit[(i + 1) * w + k])
                } else {
                    let skip = i < n && line[i] != FILLED && self.fit[(i + 1) * w + j];
                    let len = clue[j];
                    let place = i + len <= n
                        && no_empty(&self.empty_pre, i, i + len)
                        && (i + len == n || line[i + len] != FILLED)
                        && self.fit[((i + len + 1).min(n)) * w + j + 1];
                    skip || place
                };
                self.fit[i * w + j] = v;
            }
        }
        if !self.fit[0] {
            return None;
        }
        // forward pass: reach[i][j] = prefix 0..i is consistent having placed j clues
        self.can_fill.clear();
        self.can_fill.resize(n + 1, false);
        self.can_empty.clear();
        self.can_empty.resize(n, false);
        let reach = &mut self.reach;
        reach.clear();
        reach.resize((n + 2) * w, false);
        reach[0] = true;
        // difference array for "some placement fills this cell"
        let fill_diff = &mut self.fill_diff;
        fill_diff.clear();
        fill_diff.resize(n + 2, 0);
        // used[j]: minimum cells clues ..j occupy (no trailing gap).
        let used = &mut self.used;
        used.clear();
        used.push(0);
        for j in 0..k {
            used.push(used[j] + clue[j] + usize::from(j > 0));
        }
        let mut jmin = 0;
        let mut jmax = 0;
        for i in 0..=n {
            while jmax < k && used[jmax + 1] <= i {
                jmax += 1;
            }
            while self.need[jmin] > n - i {
                jmin += 1;
            }
            for j in jmin..=jmax {
                if !reach[i * w + j] || !self.fit[i * w + j] {
                    continue;
                }
                // option: cell i empty
                if i < n && line[i] != FILLED && self.fit[(i + 1) * w + j] {
                    reach[(i + 1) * w + j] = true;
                    self.can_empty[i] = true;
                }
                // option: place block j at i
                if j < k {
                    let len = clue[j];
                    let end = i + len;
                    if end <= n
                        && no_empty(&self.empty_pre, i, end)
                        && (end == n || line[end] != FILLED)
                        && self.fit[((end + 1).min(n)) * w + j + 1]
                    {
                        fill_diff[i] += 1;
                        fill_diff[end] -= 1;
                        if end < n {
                            self.can_empty[end] = true;
                        }
                        reach[((end + 1).min(n)) * w + j + 1] = true;
                    }
                }
            }
        }
        let mut changed = 0;
        let mut cover = 0;
        for i in 0..n {
            cover += fill_diff[i];
            let cf = cover > 0;
            let ce = self.can_empty[i];
            let new = match (cf, ce) {
                (true, false) => FILLED,
                (false, true) => EMPTY,
                (false, false) => return None,
                (true, true) => UNKNOWN,
            };
            if new != UNKNOWN && line[i] == UNKNOWN {
                line[i] = new;
                changed += 1;
            }
        }
        Some(changed)
    }
}

/// Solver outcome.
#[derive(Debug, Clone, Serialize)]
pub struct SolveReport {
    pub solved: bool,
    pub contradiction: bool,
    pub unknown_cells: usize,
    /// Full sweeps (all rows then all columns) needed.
    pub sweeps: usize,
    /// Line-solver invocations that made progress.
    pub productive_lines: usize,
    pub grid: Vec<u8>,
}

/// Propagation scratch shared across calls.
#[derive(Default)]
pub struct Propagator {
    ls: LineSolver,
    buf: Vec<u8>,
    dirty_r: Vec<bool>,
    dirty_c: Vec<bool>,
}

impl Propagator {
    /// Run row/column line solving on `g` to a fixed point. Returns
    /// `(ok, sweeps, productive_lines)`; `ok == false` means contradiction.
    pub fn run(&mut self, c: &Clues, g: &mut [u8]) -> (bool, usize, usize) {
        let (w, h) = (c.cols.len(), c.rows.len());
        self.buf.resize(w.max(h), 0);
        self.dirty_r.clear();
        self.dirty_r.resize(h, true);
        self.dirty_c.clear();
        self.dirty_c.resize(w, true);
        let (mut sweeps, mut productive) = (0, 0);
        loop {
            sweeps += 1;
            let mut any = false;
            for y in 0..h {
                if !std::mem::take(&mut self.dirty_r[y]) {
                    continue;
                }
                self.buf[..w].copy_from_slice(&g[y * w..y * w + w]);
                match self.ls.solve(&c.rows[y], &mut self.buf[..w]) {
                    None => return (false, sweeps, productive),
                    Some(0) => {}
                    Some(_) => {
                        for x in 0..w {
                            if g[y * w + x] != self.buf[x] {
                                self.dirty_c[x] = true;
                            }
                        }
                        g[y * w..y * w + w].copy_from_slice(&self.buf[..w]);
                        productive += 1;
                        any = true;
                    }
                }
            }
            for x in 0..w {
                if !std::mem::take(&mut self.dirty_c[x]) {
                    continue;
                }
                for y in 0..h {
                    self.buf[y] = g[y * w + x];
                }
                match self.ls.solve(&c.cols[x], &mut self.buf[..h]) {
                    None => return (false, sweeps, productive),
                    Some(0) => {}
                    Some(_) => {
                        for y in 0..h {
                            if g[y * w + x] != self.buf[y] {
                                self.dirty_r[y] = true;
                                g[y * w + x] = self.buf[y];
                            }
                        }
                        productive += 1;
                        any = true;
                    }
                }
            }
            if !any {
                return (true, sweeps, productive);
            }
        }
    }
}

/// Iterate the line solver over rows/columns to a fixed point.
pub fn solve(c: &Clues) -> SolveReport {
    let mut g = vec![UNKNOWN; c.cols.len() * c.rows.len()];
    let (ok, sweeps, productive) = Propagator::default().run(c, &mut g);
    let unknown = if ok {
        g.iter().filter(|&&v| v == UNKNOWN).count()
    } else {
        0
    };
    SolveReport {
        solved: ok && unknown == 0,
        contradiction: !ok,
        unknown_cells: unknown,
        sweeps,
        productive_lines: productive,
        grid: g,
    }
}

/// Count solutions (up to `limit`) by propagation + branching on unknown
/// cells; gives up after `budget` branch nodes (returns `None`).
pub fn count_solutions(c: &Clues, limit: usize, budget: usize) -> Option<usize> {
    fn rec(
        c: &Clues,
        g: Vec<u8>,
        p: &mut Propagator,
        limit: usize,
        found: &mut usize,
        budget: &mut usize,
    ) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let mut g = g;
        if !p.run(c, &mut g).0 {
            return true;
        }
        match g.iter().position(|&v| v == UNKNOWN) {
            None => {
                *found += 1;
                true
            }
            Some(i) => {
                for v in [FILLED, EMPTY] {
                    if *found >= limit {
                        break;
                    }
                    let mut h = g.clone();
                    h[i] = v;
                    if !rec(c, h, p, limit, found, budget) {
                        return false;
                    }
                }
                true
            }
        }
    }
    let mut found = 0;
    let mut budget = budget;
    let mut p = Propagator::default();
    let g = vec![UNKNOWN; c.cols.len() * c.rows.len()];
    rec(c, g, &mut p, limit, &mut found, &mut budget).then_some(found)
}

/// Difficulty label from solver effort.
pub fn difficulty(r: &SolveReport, w: usize, h: usize) -> (&'static str, f64) {
    let score = r.sweeps as f64 * 10.0 + r.productive_lines as f64 / (w + h).max(1) as f64 * 5.0;
    let label = match score {
        s if s < 35.0 => "easy",
        s if s < 60.0 => "medium",
        s if s < 90.0 => "hard",
        _ => "expert",
    };
    (label, (score * 10.0).round() / 10.0)
}

/// Random blob-like grid: noise smoothed with a cellular automaton.
pub fn random_grid(w: usize, h: usize, density: f64, rng: &mut Rng) -> Vec<bool> {
    let mut g: Vec<bool> = (0..w * h).map(|_| rng.chance(density)).collect();
    let mut next = g.clone();
    for _ in 0..2 {
        for y in 0..h {
            for x in 0..w {
                let mut n = 0;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if (dx, dy) != (0, 0)
                            && nx >= 0
                            && ny >= 0
                            && (nx as usize) < w
                            && (ny as usize) < h
                            && g[ny as usize * w + nx as usize]
                        {
                            n += 1;
                        }
                    }
                }
                next[y * w + x] = if g[y * w + x] { n >= 3 } else { n >= 5 };
            }
        }
        std::mem::swap(&mut g, &mut next);
    }
    g
}

/// Make a grid line-solvable by toggling cells in unresolved regions.
/// Returns the number of toggles made, or `None` if `max_fixes` was exceeded.
pub fn repair(
    grid: &mut [bool],
    w: usize,
    h: usize,
    rng: &mut Rng,
    max_fixes: usize,
) -> Option<usize> {
    let mut fixes = 0;
    loop {
        let r = solve(&clues(grid, w, h));
        if r.solved {
            return Some(fixes);
        }
        if fixes >= max_fixes {
            return None;
        }
        let unknown: Vec<usize> = (0..w * h).filter(|&i| r.grid[i] == UNKNOWN).collect();
        let i = unknown[rng.index(unknown.len())];
        grid[i] = !grid[i];
        fixes += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_solver_overlap_logic() {
        let mut ls = LineSolver::default();
        let mut line = vec![UNKNOWN; 5];
        ls.solve(&[4], &mut line).unwrap();
        assert_eq!(line, [UNKNOWN, FILLED, FILLED, FILLED, UNKNOWN]);
        let mut line = vec![UNKNOWN; 5];
        ls.solve(&[2, 2], &mut line).unwrap();
        assert_eq!(line, [FILLED, FILLED, EMPTY, FILLED, FILLED]);
        let mut line = vec![FILLED, FILLED, FILLED];
        assert!(ls.solve(&[1], &mut line).is_none());
        let mut line = vec![UNKNOWN; 3];
        ls.solve(&[], &mut line).unwrap();
        assert_eq!(line, [EMPTY; 3]);
    }

    /// The original whole-line DP (no trimming, no bounds), kept verbatim
    /// as an independent reference.
    fn reference_solve(clue: &[usize], line: &mut [u8]) -> Option<usize> {
        let n = line.len();
        let k = clue.len();
        let w = k + 1;
        let mut fit = vec![false; (n + 2) * w];
        let mut empty_pre = vec![0usize];
        for &c in line.iter() {
            let last = *empty_pre.last().unwrap_or(&0);
            empty_pre.push(last + usize::from(c == EMPTY));
        }
        let no_empty = |pre: &[usize], a: usize, b: usize| pre[b] == pre[a];
        for i in (0..=n).rev() {
            for j in (0..=k).rev() {
                let v = if j == k {
                    i == n || (line[i] != FILLED && fit[(i + 1) * w + k])
                } else {
                    let skip = i < n && line[i] != FILLED && fit[(i + 1) * w + j];
                    let len = clue[j];
                    let place = i + len <= n
                        && no_empty(&empty_pre, i, i + len)
                        && (i + len == n || line[i + len] != FILLED)
                        && fit[((i + len + 1).min(n)) * w + j + 1];
                    skip || place
                };
                fit[i * w + j] = v;
            }
        }
        if !fit[0] {
            return None;
        }
        let mut can_empty = vec![false; n];
        let mut reach = vec![false; (n + 2) * w];
        reach[0] = true;
        let mut fill_diff = vec![0i32; n + 2];
        for i in 0..=n {
            for j in 0..=k {
                if !reach[i * w + j] || !fit[i * w + j] {
                    continue;
                }
                if i < n && line[i] != FILLED && fit[(i + 1) * w + j] {
                    reach[(i + 1) * w + j] = true;
                    can_empty[i] = true;
                }
                if j < k {
                    let len = clue[j];
                    let end = i + len;
                    if end <= n
                        && no_empty(&empty_pre, i, end)
                        && (end == n || line[end] != FILLED)
                        && fit[((end + 1).min(n)) * w + j + 1]
                    {
                        fill_diff[i] += 1;
                        fill_diff[end] -= 1;
                        if end < n {
                            can_empty[end] = true;
                        }
                        reach[((end + 1).min(n)) * w + j + 1] = true;
                    }
                }
            }
        }
        let mut changed = 0;
        let mut cover = 0;
        for i in 0..n {
            cover += fill_diff[i];
            let new = match (cover > 0, can_empty[i]) {
                (true, false) => FILLED,
                (false, true) => EMPTY,
                (false, false) => return None,
                (true, true) => UNKNOWN,
            };
            if new != UNKNOWN && line[i] == UNKNOWN {
                line[i] = new;
                changed += 1;
            }
        }
        Some(changed)
    }

    #[test]
    fn line_solver_matches_reference_dp() {
        let mut rng = Rng::new(21);
        let mut a = LineSolver::default();
        for _ in 0..100_000 {
            let n = rng.index(16);
            // clue from a random line, then a partially known (possibly
            // inconsistent) line state
            let truth: Vec<bool> = (0..n).map(|_| rng.chance(0.5)).collect();
            let clue = if rng.chance(0.1) {
                vec![1 + rng.index(4); rng.index(3)]
            } else {
                line_clue(truth.iter().copied())
            };
            let line: Vec<u8> = (0..n)
                .map(|i| match rng.index(4) {
                    0 | 1 => UNKNOWN,
                    2 => {
                        if truth[i] {
                            FILLED
                        } else {
                            EMPTY
                        }
                    }
                    _ => {
                        if rng.chance(0.5) {
                            FILLED
                        } else {
                            EMPTY
                        }
                    }
                })
                .collect();
            let (mut l1, mut l2) = (line.clone(), line.clone());
            let r1 = a.solve(&clue, &mut l1);
            let r2 = reference_solve(&clue, &mut l2);
            assert_eq!(r1, r2, "{clue:?} {line:?}");
            if r1.is_some() {
                assert_eq!(l1, l2, "{clue:?} {line:?}");
            }
        }
    }

    #[test]
    fn ambiguous_puzzle_not_solved_and_repair_fixes() {
        // diagonal 2x2 has two solutions
        let c = Clues {
            rows: vec![vec![1], vec![1]],
            cols: vec![vec![1], vec![1]],
        };
        let r = solve(&c);
        assert!(!r.solved && !r.contradiction && r.unknown_cells == 4);
        assert_eq!(count_solutions(&c, 5, 1000), Some(2));
        let none = Clues {
            rows: vec![vec![2], vec![]],
            cols: vec![vec![1], vec![]],
        };
        assert_eq!(count_solutions(&none, 5, 1000), Some(0));
        let mut rng = Rng::new(4);
        let mut g = random_grid(10, 10, 0.5, &mut rng);
        repair(&mut g, 10, 10, &mut rng, 200).unwrap();
        let r = solve(&clues(&g, 10, 10));
        assert!(r.solved);
        let filled: Vec<bool> = r.grid.iter().map(|&v| v == FILLED).collect();
        assert_eq!(filled, g);
    }
}
