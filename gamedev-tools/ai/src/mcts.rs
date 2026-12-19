//! Small turn-based game search: m,n,k-games (tic-tac-toe, connect-four style with gravity),
//! negamax alpha-beta with a transposition table, and UCT Monte-Carlo tree search.

use crate::common::{FxHashMap, Rng};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Outcome {
    Win(u8),
    Draw,
}

/// Two-player, zero-sum, perfect-information game.
pub trait Game: Clone {
    fn to_move(&self) -> u8;
    fn legal(&self, out: &mut Vec<u16>);
    fn play(&mut self, m: u16);
    fn outcome(&self) -> Option<Outcome>;
    /// Exact position key (no collisions).
    fn key(&self) -> u128;
    fn render(&self) -> String;
}

/// m×n board, k in a row wins; with `gravity` pieces drop to the lowest free row of a column.
#[derive(Debug, Clone)]
pub struct Mnk {
    pub w: usize,
    pub h: usize,
    pub k: usize,
    pub gravity: bool,
    bb: [u64; 2],
    side: u8,
    moves: usize,
    result: Option<Outcome>,
    /// Bitboard line detection per direction (E, S, SE, SW): shift to the next cell of
    /// the line and the cells whose next cell in that direction is on the board.
    line_shift: [u32; 4],
    line_valid: [u64; 4],
    /// All board cells.
    full: u64,
}

impl Mnk {
    pub fn new(w: usize, h: usize, k: usize, gravity: bool) -> Result<Mnk, String> {
        if w * h > 64 || w == 0 || h == 0 {
            return Err(format!("board {w}x{h} must have 1..=64 cells"));
        }
        if k == 0 || (k > w && k > h) {
            return Err(format!("k={k} cannot fit on a {w}x{h} board"));
        }
        let mut line_shift = [0u32; 4];
        let mut line_valid = [0u64; 4];
        for (d, &(dx, dy)) in LINE_DIRS.iter().enumerate() {
            line_shift[d] = (dy * w as i32 + dx) as u32;
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        line_valid[d] |= 1u64 << (y as usize * w + x as usize);
                    }
                }
            }
        }
        let cells = w * h;
        Ok(Mnk {
            w,
            h,
            k,
            gravity,
            bb: [0, 0],
            side: 0,
            moves: 0,
            result: None,
            line_shift,
            line_valid,
            full: if cells == 64 {
                u64::MAX
            } else {
                (1u64 << cells) - 1
            },
        })
    }
    pub fn tictactoe() -> Mnk {
        Mnk::new(3, 3, 3, false).unwrap()
    }
    pub fn connect_four() -> Mnk {
        Mnk::new(7, 6, 4, true).unwrap()
    }
    #[inline]
    fn occupied(&self, i: usize) -> bool {
        (self.bb[0] | self.bb[1]) >> i & 1 == 1
    }
    /// True when `bb` holds `k` in a row (in any direction) that includes cell `i`.
    #[inline]
    fn line_through(&self, bb: u64, i: usize) -> bool {
        let cell = 1u64 << i;
        for d in 0..4 {
            let (s, valid) = (self.line_shift[d], self.line_valid[d]);
            // run[j] = cells starting a run of j+1 stones along direction d.
            let mut run = bb;
            for _ in 1..self.k {
                run = bb & valid & run.checked_shr(s).unwrap_or(0);
                if run == 0 {
                    break;
                }
            }
            if run == 0 {
                continue;
            }
            // Cells covered by those runs; the line counts only if it includes `i`.
            let mut cover = run;
            let mut r = run;
            for _ in 1..self.k {
                r = r.checked_shl(s).unwrap_or(0);
                cover |= r;
            }
            if cover & cell != 0 {
                return true;
            }
        }
        false
    }
    /// Applies a sequence like "4,4,3" (columns with gravity, cell indices otherwise).
    pub fn play_seq(&mut self, seq: &str) -> Result<(), String> {
        let mut legal = Vec::new();
        for tok in seq.split(',').filter(|t| !t.trim().is_empty()) {
            let m: u16 = tok
                .trim()
                .parse()
                .map_err(|e| format!("bad move {tok:?}: {e}"))?;
            self.legal(&mut legal);
            if !legal.contains(&m) {
                return Err(format!("illegal move {m}"));
            }
            self.play(m);
        }
        Ok(())
    }
}

impl Game for Mnk {
    fn to_move(&self) -> u8 {
        self.side
    }
    fn legal(&self, out: &mut Vec<u16>) {
        out.clear();
        if self.result.is_some() {
            return;
        }
        if self.gravity {
            // Centre-first ordering helps alpha-beta.
            let c = self.w / 2;
            for d in 0..self.w {
                let col = if d % 2 == 0 {
                    c + d / 2
                } else {
                    c.wrapping_sub(d / 2 + 1)
                };
                if col < self.w && !self.occupied(col) {
                    out.push(col as u16);
                }
            }
        } else {
            // Free cells in ascending index order.
            let mut free = !(self.bb[0] | self.bb[1]) & self.full;
            while free != 0 {
                out.push(free.trailing_zeros() as u16);
                free &= free - 1;
            }
        }
    }
    fn play(&mut self, m: u16) {
        let i = if self.gravity {
            let col = m as usize;
            let row = (0..self.h)
                .rev()
                .find(|&r| !self.occupied(r * self.w + col))
                .expect("column full");
            row * self.w + col
        } else {
            m as usize
        };
        let p = self.side as usize;
        self.bb[p] |= 1 << i;
        self.moves += 1;
        if self.line_through(self.bb[p], i) {
            self.result = Some(Outcome::Win(self.side));
        }
        if self.result.is_none() && self.moves == self.w * self.h {
            self.result = Some(Outcome::Draw);
        }
        self.side ^= 1;
    }
    fn outcome(&self) -> Option<Outcome> {
        self.result
    }
    fn key(&self) -> u128 {
        // Positions are uniquely determined by the two bitboards (side to move follows).
        (self.bb[0] as u128) << 64 | self.bb[1] as u128
    }
    fn render(&self) -> String {
        let mut s = String::new();
        for y in 0..self.h {
            for x in 0..self.w {
                let i = y * self.w + x;
                s.push(if self.bb[0] >> i & 1 == 1 {
                    'X'
                } else if self.bb[1] >> i & 1 == 1 {
                    'O'
                } else {
                    '.'
                });
            }
            s.push('\n');
        }
        s
    }
}

/// Line directions for win detection: east, south, south-east, south-west.
const LINE_DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (-1, 1)];

const WIN: i32 = 10_000;

#[derive(Clone, Copy)]
enum Bound {
    Exact,
    Lower,
    Upper,
}

/// Negamax alpha-beta with transposition table; scores are from the side to move.
pub struct Solver {
    tt: FxHashMap<(u128, u8), (i32, Bound, u32)>,
    bufs: Vec<Vec<u16>>,
    pub nodes: u64,
}

impl Default for Solver {
    fn default() -> Self {
        Solver::new()
    }
}

impl Solver {
    pub fn new() -> Self {
        Solver {
            tt: FxHashMap::default(),
            bufs: Vec::new(),
            nodes: 0,
        }
    }

    /// Exact value (`depth = u32::MAX`) or depth-limited value (unknown leaves score 0).
    pub fn negamax<G: Game>(
        &mut self,
        g: &G,
        depth: u32,
        ply: u32,
        mut alpha: i32,
        mut beta: i32,
    ) -> i32 {
        self.nodes += 1;
        if let Some(o) = g.outcome() {
            return match o {
                Outcome::Draw => 0,
                // The previous mover won, so the side to move lost.
                Outcome::Win(_) => -(WIN - ply as i32),
            };
        }
        if depth == 0 {
            return 0;
        }
        let key = (g.key(), g.to_move());
        let a0 = alpha;
        if let Some(&(v, b, d)) = self.tt.get(&key) {
            if d >= depth {
                match b {
                    Bound::Exact => return v,
                    Bound::Lower => alpha = alpha.max(v),
                    Bound::Upper => beta = beta.min(v),
                }
                if alpha >= beta {
                    return v;
                }
            }
        }
        let mut moves = self.bufs.pop().unwrap_or_default();
        g.legal(&mut moves);
        let mut best = -WIN - 1;
        for &m in &moves {
            let mut c = g.clone();
            c.play(m);
            let v = -self.negamax(&c, depth - 1, ply + 1, -beta, -alpha);
            if v > best {
                best = v;
            }
            alpha = alpha.max(v);
            if alpha >= beta {
                break;
            }
        }
        self.bufs.push(moves);
        let bound = if best <= a0 {
            Bound::Upper
        } else if best >= beta {
            Bound::Lower
        } else {
            Bound::Exact
        };
        self.tt.insert(key, (best, bound, depth));
        best
    }

    /// Best move and its score for the side to move.
    pub fn best_move<G: Game>(&mut self, g: &G, depth: u32) -> Option<(u16, i32)> {
        let mut moves = Vec::new();
        g.legal(&mut moves);
        let mut best: Option<(u16, i32)> = None;
        let mut alpha = -WIN - 1;
        for m in moves {
            let mut c = g.clone();
            c.play(m);
            // Null-window style: later moves only need to prove they are not better.
            let v = -self.negamax(&c, depth.saturating_sub(1), 1, -WIN - 1, -alpha);
            if best.is_none_or(|(_, b)| v > b) {
                best = Some((m, v));
                alpha = v;
            }
        }
        best
    }
}

/// Interprets a negamax score.
pub fn describe_score(v: i32) -> &'static str {
    if v > WIN / 2 {
        "win"
    } else if v < -WIN / 2 {
        "loss"
    } else {
        "draw"
    }
}

struct Node {
    first_child: u32,
    n_children: u16,
    mv: u16,
    visits: u32,
    /// Total reward from the perspective of the player who made `mv`.
    reward: f64,
}

/// UCT Monte-Carlo tree search with an arena that is reused between searches.
pub struct Mcts {
    nodes: Vec<Node>,
    path: Vec<u32>,
    moves: Vec<u16>,
    pub c: f64,
    rng: Rng,
}

impl Mcts {
    pub fn new(seed: u64) -> Self {
        Mcts {
            nodes: Vec::with_capacity(1 << 14),
            path: Vec::with_capacity(64),
            moves: Vec::with_capacity(64),
            c: 1.4,
            rng: Rng::new(seed),
        }
    }

    pub fn search<G: Game>(&mut self, root: &G, iterations: u32) -> Option<u16> {
        self.nodes.clear();
        self.nodes.push(Node {
            first_child: 0,
            n_children: 0,
            mv: 0,
            visits: 0,
            reward: 0.0,
        });
        for _ in 0..iterations {
            let mut g = root.clone();
            self.path.clear();
            self.path.push(0);
            let mut cur = 0usize;
            // Selection.
            while self.nodes[cur].n_children > 0 {
                let parent_visits = self.nodes[cur].visits.max(1) as f64;
                let (fc, nc) = (
                    self.nodes[cur].first_child as usize,
                    self.nodes[cur].n_children as usize,
                );
                let mut best = fc;
                let mut best_v = f64::NEG_INFINITY;
                for ch in fc..fc + nc {
                    let n = &self.nodes[ch];
                    let v = if n.visits == 0 {
                        f64::INFINITY
                    } else {
                        n.reward / n.visits as f64
                            + self.c * (parent_visits.ln() / n.visits as f64).sqrt()
                    };
                    if v > best_v {
                        best_v = v;
                        best = ch;
                    }
                }
                cur = best;
                g.play(self.nodes[cur].mv);
                self.path.push(cur as u32);
            }
            // Expansion (all children at once, contiguous in the arena).
            if g.outcome().is_none() && self.nodes[cur].visits > 0 {
                g.legal(&mut self.moves);
                let first = self.nodes.len() as u32;
                for &m in &self.moves {
                    self.nodes.push(Node {
                        first_child: 0,
                        n_children: 0,
                        mv: m,
                        visits: 0,
                        reward: 0.0,
                    });
                }
                self.nodes[cur].first_child = first;
                self.nodes[cur].n_children = self.moves.len() as u16;
                cur = first as usize;
                g.play(self.nodes[cur].mv);
                self.path.push(cur as u32);
            }
            // Rollout.
            while g.outcome().is_none() {
                g.legal(&mut self.moves);
                let m = self.moves[self.rng.below(self.moves.len())];
                g.play(m);
            }
            let out = g.outcome().unwrap_or(Outcome::Draw);
            // Backpropagation: the mover into node at depth d is player (root.to_move + d - 1) % 2.
            let root_side = root.to_move();
            for (d, &ni) in self.path.iter().enumerate() {
                let node = &mut self.nodes[ni as usize];
                node.visits += 1;
                if d == 0 {
                    continue;
                }
                let mover = (root_side + (d as u8 - 1) % 2) % 2;
                node.reward += match out {
                    Outcome::Draw => 0.5,
                    Outcome::Win(p) if p == mover => 1.0,
                    Outcome::Win(_) => 0.0,
                };
            }
        }
        let root = &self.nodes[0];
        let (fc, nc) = (root.first_child as usize, root.n_children as usize);
        (fc..fc + nc)
            .max_by_key(|&i| self.nodes[i].visits)
            .map(|i| self.nodes[i].mv)
    }
}

/// A move-picking policy for matches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bot {
    Random,
    Mcts(u32),
    AlphaBeta(u32),
}

impl std::str::FromStr for Bot {
    type Err = String;
    fn from_str(s: &str) -> Result<Bot, String> {
        let (kind, arg) = s.split_once(':').unwrap_or((s, ""));
        let num = |d: u32| {
            if arg.is_empty() {
                Ok(d)
            } else {
                arg.parse::<u32>()
                    .map_err(|e| format!("bad bot parameter in {s:?}: {e}"))
            }
        };
        match kind {
            "random" => Ok(Bot::Random),
            "mcts" => Ok(Bot::Mcts(num(1000)?)),
            "alphabeta" | "ab" => Ok(Bot::AlphaBeta(num(6)?)),
            _ => Err(format!("unknown bot {s:?} (random, mcts:N, alphabeta:D)")),
        }
    }
}

/// Plays one game; returns the outcome. Each bot keeps its own reusable search state.
pub fn play_game<G: Game>(start: &G, bots: [Bot; 2], seed: u64) -> Outcome {
    let mut g = start.clone();
    let mut rng = Rng::new(seed);
    let mut mcts = [Mcts::new(seed ^ 1), Mcts::new(seed ^ 2)];
    let mut solvers = [Solver::new(), Solver::new()];
    let mut moves = Vec::new();
    while g.outcome().is_none() {
        let p = g.to_move() as usize;
        g.legal(&mut moves);
        let m = match bots[p] {
            Bot::Random => moves[rng.below(moves.len())],
            Bot::Mcts(n) => mcts[p].search(&g, n).unwrap_or(moves[0]),
            Bot::AlphaBeta(d) => solvers[p].best_move(&g, d).map_or(moves[0], |(m, _)| m),
        };
        g.play(m);
    }
    g.outcome().unwrap_or(Outcome::Draw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference k-in-a-row check through the last stone (the original scan).
    fn slow_line(g: &Mnk, p: usize, i: usize) -> bool {
        let count = |dx: i32, dy: i32| {
            let (mut n, mut cx, mut cy) = (0, (i % g.w) as i32 + dx, (i / g.w) as i32 + dy);
            while cx >= 0 && cy >= 0 && (cx as usize) < g.w && (cy as usize) < g.h {
                if g.bb[p] >> (cy as usize * g.w + cx as usize) & 1 == 0 {
                    break;
                }
                n += 1;
                cx += dx;
                cy += dy;
            }
            n
        };
        [(1, 0), (0, 1), (1, 1), (1, -1)]
            .iter()
            .any(|&(dx, dy)| 1 + count(dx, dy) + count(-dx, -dy) >= g.k)
    }

    #[test]
    fn bitboard_lines_match_scan() {
        let mut rng = Rng::new(9);
        for &(w, h, k) in &[
            (3, 3, 3),
            (7, 6, 4),
            (4, 4, 3),
            (8, 8, 5),
            (5, 1, 2),
            (1, 6, 3),
            (2, 2, 1),
        ] {
            let mut g = Mnk::new(w, h, k, false).unwrap();
            for _ in 0..300 {
                g.bb = [rng.next_u64() & g.full, 0];
                for i in 0..w * h {
                    if g.bb[0] >> i & 1 == 1 {
                        assert_eq!(
                            g.line_through(g.bb[0], i),
                            slow_line(&g, 0, i),
                            "{w}x{h} k{k}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tictactoe_is_a_draw() {
        let g = Mnk::tictactoe();
        let mut s = Solver::new();
        let v = s.negamax(&g, u32::MAX, 0, -WIN - 1, WIN + 1);
        assert_eq!(describe_score(v), "draw");
    }

    #[test]
    fn detects_wins_and_gravity() {
        let mut g = Mnk::connect_four();
        g.play_seq("3,4,3,4,3,4,3").unwrap();
        assert_eq!(g.outcome(), Some(Outcome::Win(0)));
        let mut t = Mnk::tictactoe();
        t.play_seq("0,3,1,4").unwrap();
        let mut s = Solver::new();
        assert_eq!(
            s.best_move(&t, u32::MAX)
                .map(|(m, v)| (m, describe_score(v))),
            Some((2, "win"))
        );
        assert!(t.play_seq("0").is_err());
    }

    #[test]
    fn mcts_finds_the_winning_move_and_beats_random() {
        let mut t = Mnk::tictactoe();
        t.play_seq("0,3,1,4").unwrap();
        let mut m = Mcts::new(7);
        assert_eq!(m.search(&t, 2000), Some(2));
        let g = Mnk::tictactoe();
        let mut losses = 0;
        for seed in 0..10 {
            if play_game(&g, [Bot::Random, Bot::Mcts(500)], seed) == Outcome::Win(0) {
                losses += 1;
            }
        }
        assert!(losses <= 1, "mcts lost {losses} games to random");
    }
}
