//! Match-3 board generator, hint finder and cascade simulator.
//!
//! Boards are generated without starting matches and with at least one legal
//! swap. A greedy player is simulated for the level's move budget (with
//! seeded refills and cascades) to estimate score distribution and pass rate.

use crate::common::{mean, percentile, GsError, GsResult, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Level {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub colors: u8,
    pub moves: u32,
    pub target_score: u64,
    #[serde(default = "d_min")]
    pub min_pass_rate: f64,
    #[serde(default = "d_max")]
    pub max_pass_rate: f64,
    #[serde(default = "d_base")]
    pub points_per_tile: u64,
    /// Each cascade step adds this fraction to the score multiplier.
    #[serde(default = "d_casc")]
    pub cascade_bonus: f64,
    /// Optional fixed starting board, rows of letters A.. (one per color).
    #[serde(default)]
    pub board: Option<Vec<String>>,
}
fn d_min() -> f64 {
    0.5
}
fn d_max() -> f64 {
    1.0
}
fn d_base() -> u64 {
    10
}
fn d_casc() -> f64 {
    0.5
}

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub w: usize,
    pub h: usize,
    pub colors: u8,
    pub cells: Vec<u8>,
    marks: Vec<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Swap {
    pub x: usize,
    pub y: usize,
    /// true: swap with (x+1, y); false: swap with (x, y+1).
    pub horizontal: bool,
}

impl Board {
    pub fn empty(w: usize, h: usize, colors: u8) -> Self {
        Board {
            w,
            h,
            colors,
            cells: vec![0; w * h],
            marks: vec![false; w * h],
        }
    }

    pub fn parse(rows: &[String], colors: u8) -> GsResult<Self> {
        let h = rows.len();
        let w = rows.first().map(|r| r.trim().len()).unwrap_or(0);
        if w == 0 || h == 0 {
            return Err(GsError::Invalid("empty board".into()));
        }
        let mut b = Board::empty(w, h, colors);
        for (y, row) in rows.iter().enumerate() {
            let row = row.trim();
            if row.len() != w {
                return Err(GsError::Invalid(format!("board row {y} has wrong width")));
            }
            for (x, ch) in row.bytes().enumerate() {
                let c = ch.wrapping_sub(b'A');
                if c >= colors {
                    return Err(GsError::Invalid(format!(
                        "board cell ({x},{y}) '{}' is not one of {colors} colors",
                        ch as char
                    )));
                }
                b.cells[y * w + x] = c;
            }
        }
        Ok(b)
    }

    pub fn to_rows(&self) -> Vec<String> {
        (0..self.h)
            .map(|y| {
                (0..self.w)
                    .map(|x| (b'A' + self.cells[y * self.w + x]) as char)
                    .collect()
            })
            .collect()
    }

    fn at(&self, x: usize, y: usize) -> u8 {
        self.cells[y * self.w + x]
    }

    /// Fill with random colors so that no line of three exists.
    pub fn fill_without_matches(&mut self, rng: &mut Rng) {
        for y in 0..self.h {
            for x in 0..self.w {
                let mut c;
                loop {
                    c = rng.below(self.colors as usize) as u8;
                    let left = x >= 2 && self.at(x - 1, y) == c && self.at(x - 2, y) == c;
                    let up = y >= 2 && self.at(x, y - 1) == c && self.at(x, y - 2) == c;
                    if !left && !up {
                        break;
                    }
                }
                self.cells[y * self.w + x] = c;
            }
        }
    }

    /// Length of the run through (x, y) along one axis.
    #[inline]
    fn run_len(&self, x: usize, y: usize, horizontal: bool) -> usize {
        let w = self.w;
        let i = y * w + x;
        let c = self.cells[i];
        if horizontal {
            let row = &self.cells[y * w..y * w + w];
            1 + row[..x].iter().rev().take_while(|&&v| v == c).count()
                + row[x + 1..].iter().take_while(|&&v| v == c).count()
        } else {
            let cells = &self.cells;
            let mut n = 1;
            let mut j = i;
            while j >= w && cells[j - w] == c {
                j -= w;
                n += 1;
            }
            let mut j = i + w;
            while j < cells.len() && cells[j] == c {
                j += w;
                n += 1;
            }
            n
        }
    }

    /// Tiles that would match at (x, y) (0 if none).
    fn match_at(&self, x: usize, y: usize) -> usize {
        let hz = self.run_len(x, y, true);
        let vt = self.run_len(x, y, false);
        (if hz >= 3 { hz } else { 0 }) + (if vt >= 3 { vt } else { 0 })
    }

    fn other(s: Swap) -> (usize, usize) {
        if s.horizontal {
            (s.x + 1, s.y)
        } else {
            (s.x, s.y + 1)
        }
    }

    fn apply_swap(&mut self, s: Swap) {
        let (ox, oy) = Self::other(s);
        self.cells.swap(s.y * self.w + s.x, oy * self.w + ox);
    }

    /// Immediate tiles matched by a swap (0 → illegal). Board is restored.
    pub fn swap_gain(&mut self, s: Swap) -> usize {
        let (ox, oy) = Self::other(s);
        if ox >= self.w || oy >= self.h || self.at(s.x, s.y) == self.at(ox, oy) {
            return 0;
        }
        self.apply_swap(s);
        let g = self.match_at(s.x, s.y) + self.match_at(ox, oy);
        self.apply_swap(s);
        g
    }

    /// Visit every legal swap.
    pub fn for_each_move(&mut self, mut f: impl FnMut(Swap, usize)) {
        for y in 0..self.h {
            for x in 0..self.w {
                for horizontal in [true, false] {
                    let s = Swap { x, y, horizontal };
                    let g = self.swap_gain(s);
                    if g > 0 {
                        f(s, g);
                    }
                }
            }
        }
    }

    pub fn hints(&mut self) -> Vec<(Swap, usize)> {
        let mut v = Vec::new();
        self.for_each_move(|s, g| v.push((s, g)));
        v.sort_by_key(|m| std::cmp::Reverse(m.1));
        v
    }

    pub fn has_move(&mut self) -> bool {
        let mut any = false;
        self.for_each_move(|_, _| any = true);
        any
    }

    /// Mark all runs of 3+; returns number of marked cells.
    pub fn mark_matches(&mut self) -> usize {
        self.marks.iter_mut().for_each(|m| *m = false);
        let (w, h) = (self.w, self.h);
        for y in 0..h {
            let mut x = 0;
            while x < w {
                let n = self.run_len_forward(x, y, true);
                if n >= 3 {
                    (x..x + n).for_each(|i| self.marks[y * w + i] = true);
                }
                x += n;
            }
        }
        for x in 0..w {
            let mut y = 0;
            while y < h {
                let n = self.run_len_forward(x, y, false);
                if n >= 3 {
                    (y..y + n).for_each(|j| self.marks[j * w + x] = true);
                }
                y += n;
            }
        }
        self.marks.iter().filter(|m| **m).count()
    }

    fn run_len_forward(&self, x: usize, y: usize, horizontal: bool) -> usize {
        let c = self.at(x, y);
        let mut n = 1;
        if horizontal {
            while x + n < self.w && self.at(x + n, y) == c {
                n += 1;
            }
        } else {
            while y + n < self.h && self.at(x, y + n) == c {
                n += 1;
            }
        }
        n
    }

    /// Remove marked cells, drop columns down and refill from the top.
    fn collapse(&mut self, rng: &mut Rng) {
        let w = self.w;
        for x in 0..w {
            let mut write = self.h;
            for y in (0..self.h).rev() {
                if !self.marks[y * w + x] {
                    write -= 1;
                    self.cells[write * w + x] = self.cells[y * w + x];
                }
            }
            for y in 0..write {
                self.cells[y * w + x] = rng.below(self.colors as usize) as u8;
            }
        }
    }

    /// Resolve matches and cascades. Returns (score, cascade steps).
    pub fn resolve(&mut self, rng: &mut Rng, per_tile: u64, bonus: f64) -> (u64, u32) {
        let (mut score, mut depth) = (0u64, 0u32);
        loop {
            let n = self.mark_matches();
            if n == 0 {
                return (score, depth);
            }
            let mult = 1.0 + bonus * depth as f64;
            score += (n as f64 * per_tile as f64 * mult).round() as u64;
            self.collapse(rng);
            depth += 1;
        }
    }
}

/// Generate a board with no starting matches and at least one move.
pub fn generate(w: usize, h: usize, colors: u8, rng: &mut Rng) -> GsResult<Board> {
    if colors < 3 {
        return Err(GsError::Invalid("need at least 3 colors".into()));
    }
    if w < 3 || h < 3 {
        return Err(GsError::Invalid("board must be at least 3x3".into()));
    }
    let mut b = Board::empty(w, h, colors);
    for _ in 0..10_000 {
        b.fill_without_matches(rng);
        if b.has_move() {
            return Ok(b);
        }
    }
    Err(GsError::Invalid(
        "could not generate a playable board".into(),
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct Match3Report {
    pub name: String,
    pub board: Vec<String>,
    pub board_issues: Vec<String>,
    pub hints: Vec<(Swap, usize)>,
    pub trials: u32,
    pub mean_score: f64,
    pub p10_score: f64,
    pub p90_score: f64,
    pub target_score: u64,
    pub pass_rate: f64,
    pub mean_cascades_per_move: f64,
    pub mean_reshuffles: f64,
    pub failures: Vec<String>,
    pub pass: bool,
}

pub fn analyze(level: &Level, trials: u32, seed: u64) -> GsResult<Match3Report> {
    let mut rng = Rng::new(seed);
    let mut issues = Vec::new();
    let mut start = match &level.board {
        Some(rows) => {
            let mut b = Board::parse(rows, level.colors)?;
            let m = b.mark_matches();
            if m > 0 {
                issues.push(format!("starting board already has {m} matched tiles"));
            }
            if !b.has_move() {
                issues.push("starting board has no legal move".into());
            }
            b
        }
        None => generate(level.width, level.height, level.colors, &mut rng)?,
    };
    let hints: Vec<(Swap, usize)> = start.hints().into_iter().take(5).collect();
    let mut scores = Vec::with_capacity(trials as usize);
    let (mut casc_total, mut moves_total, mut reshuffles) = (0u64, 0u64, 0u64);
    let mut board = start.clone();
    for _ in 0..trials.max(1) {
        board.cells.copy_from_slice(&start.cells);
        let mut score = 0u64;
        for _ in 0..level.moves {
            let mut best: Option<(Swap, usize)> = None;
            board.for_each_move(|s, g| {
                if best.is_none_or(|b| g > b.1) {
                    best = Some((s, g));
                }
            });
            let Some((mv, _)) = best else {
                reshuffles += 1;
                board.fill_without_matches(&mut rng);
                continue;
            };
            board.apply_swap(mv);
            let (s, d) = board.resolve(&mut rng, level.points_per_tile, level.cascade_bonus);
            score += s;
            casc_total += d.saturating_sub(1) as u64;
            moves_total += 1;
        }
        scores.push(score as f64);
    }
    let n = scores.len() as f64;
    let pass_rate = scores
        .iter()
        .filter(|s| **s >= level.target_score as f64)
        .count() as f64
        / n;
    let mut failures = issues.clone();
    if pass_rate < level.min_pass_rate {
        failures.push(format!(
            "pass rate {:.3} < {:.3} (level too hard)",
            pass_rate, level.min_pass_rate
        ));
    }
    if pass_rate > level.max_pass_rate {
        failures.push(format!(
            "pass rate {:.3} > {:.3} (level too easy)",
            pass_rate, level.max_pass_rate
        ));
    }
    Ok(Match3Report {
        name: level.name.clone(),
        board: start.to_rows(),
        board_issues: issues,
        hints,
        trials: trials.max(1),
        mean_score: mean(&scores),
        p10_score: percentile(&scores, 10.0),
        p90_score: percentile(&scores, 90.0),
        target_score: level.target_score,
        pass_rate,
        mean_cascades_per_move: casc_total as f64 / moves_total.max(1) as f64,
        mean_reshuffles: reshuffles as f64 / n,
        pass: failures.is_empty(),
        failures,
    })
}

pub fn render(r: &Match3Report) -> String {
    let mut s = format!("level '{}'\nboard:\n", r.name);
    for row in &r.board {
        s += &format!("  {row}\n");
    }
    s += "top hints:\n";
    for (m, g) in &r.hints {
        s += &format!(
            "  swap ({},{}) {} -> {} tiles\n",
            m.x,
            m.y,
            if m.horizontal { "right" } else { "down" },
            g
        );
    }
    s += &format!(
        "{} trials: score mean {:.0} (p10 {:.0}, p90 {:.0}), target {}\npass rate {:.3}, cascades/move {:.3}, reshuffles/level {:.2}\n",
        r.trials, r.mean_score, r.p10_score, r.p90_score, r.target_score, r.pass_rate,
        r.mean_cascades_per_move, r.mean_reshuffles
    );
    for f in &r.failures {
        s += &format!("FAIL: {f}\n");
    }
    s += if r.pass {
        "RESULT: pass\n"
    } else {
        "RESULT: fail\n"
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_boards_have_no_matches_and_a_move() {
        let mut rng = Rng::new(11);
        for _ in 0..50 {
            let mut b = generate(8, 8, 5, &mut rng).unwrap();
            assert_eq!(b.mark_matches(), 0);
            assert!(b.has_move());
        }
        assert!(generate(8, 8, 2, &mut rng).is_err());
    }

    #[test]
    fn swap_gain_and_cascade() {
        let rows: Vec<String> = ["ABAC", "BCBD", "CDCA", "DADB"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut b = Board::parse(&rows, 4).unwrap();
        assert_eq!(b.mark_matches(), 0);
        // Swapping (1,0)<->(1,1) puts B,C... check gain is symmetric and restores.
        let before = b.cells.clone();
        let _ = b.swap_gain(Swap {
            x: 1,
            y: 0,
            horizontal: false,
        });
        assert_eq!(b.cells, before);
        // A column of three same tiles resolves and scores 3 tiles.
        let rows: Vec<String> = ["ABC", "ACB", "ABC"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut b = Board::parse(&rows, 3).unwrap();
        let mut rng = Rng::new(1);
        let (score, depth) = b.resolve(&mut rng, 10, 0.0);
        assert!(score >= 30 && depth >= 1);
    }

    #[test]
    fn simulation_is_reproducible() {
        let lvl = Level {
            name: "t".into(),
            width: 7,
            height: 7,
            colors: 5,
            moves: 10,
            target_score: 500,
            min_pass_rate: 0.0,
            max_pass_rate: 1.0,
            points_per_tile: 10,
            cascade_bonus: 0.5,
            board: None,
        };
        let a = analyze(&lvl, 50, 9).unwrap();
        let b = analyze(&lvl, 50, 9).unwrap();
        assert_eq!(a.mean_score, b.mean_score);
        assert!(a.mean_score > 0.0);
    }
}
