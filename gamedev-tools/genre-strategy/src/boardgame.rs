//! Generic grid board-game rules engine with minimax self-play.
//!
//! Games are defined in TOML: board size, either *placement* (drop a stone on
//! any empty cell, optionally with gravity) or *movement* (pieces move by
//! vectors, stepping or sliding, with move / capture modes), optional
//! custodial capture, and win conditions (k-in-a-row, reaching the far row,
//! eliminating or stalemating the opponent). Self-play with seeded random
//! openings followed by alpha-beta negamax measures first-player advantage
//! and draw rate.

use crate::common::{GsError, GsResult, Rng};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_CELLS: usize = 128;
type Cells = [i8; MAX_CELLS];

#[derive(Debug, Clone, Deserialize)]
pub struct GameDef {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub rules: Rules,
    #[serde(default)]
    pub moves: Vec<MoveVec>,
    pub selfplay: SelfPlay,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rules {
    /// "place" or "move".
    pub kind: String,
    #[serde(default)]
    pub gravity: bool,
    /// k-in-a-row needed to win (0 disables).
    #[serde(default)]
    pub win_line: usize,
    /// "none" or "custodial" (a single enemy piece flanked orthogonally).
    #[serde(default = "d_none")]
    pub capture: String,
    #[serde(default)]
    pub reach_goal: bool,
    /// Rows of starting pieces per side in movement games.
    #[serde(default)]
    pub setup_rows: usize,
    pub max_plies: u32,
}
fn d_none() -> String {
    "none".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct MoveVec {
    pub dx: i32,
    /// Positive = forward for the moving player.
    pub dy: i32,
    #[serde(default)]
    pub slide: bool,
    /// "move", "capture" or "both".
    #[serde(default = "d_both")]
    pub mode: String,
}
fn d_both() -> String {
    "both".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct SelfPlay {
    pub games: u32,
    pub depth: u32,
    #[serde(default)]
    pub random_opening: u32,
    pub max_advantage: f64,
    pub max_draw: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mv {
    pub from: u16,
    pub to: u16,
}
const PLACE: u16 = u16::MAX;

/// Compiled game: validated rules plus precomputed win windows.
pub struct Game {
    w: i32,
    h: i32,
    place: bool,
    gravity: bool,
    win_line: usize,
    custodial: bool,
    reach_goal: bool,
    max_plies: u32,
    vecs: Vec<(i32, i32, bool, bool, bool)>, // dx, dy, slide, can_move, can_capture
    windows: Vec<u16>,
    setup: Cells,
}

impl Game {
    pub fn compile(def: &GameDef) -> GsResult<Self> {
        let n = def.width * def.height;
        if def.width < 2 || def.height < 2 || n > MAX_CELLS {
            return Err(GsError::Invalid(format!(
                "board must be at least 2x2 and at most {MAX_CELLS} cells"
            )));
        }
        let place = match def.rules.kind.as_str() {
            "place" => true,
            "move" => false,
            k => return Err(GsError::Invalid(format!("unknown rules.kind '{k}'"))),
        };
        let custodial = match def.rules.capture.as_str() {
            "none" => false,
            "custodial" => true,
            c => return Err(GsError::Invalid(format!("unknown capture rule '{c}'"))),
        };
        if def.rules.win_line > def.width.max(def.height) {
            return Err(GsError::Invalid("win_line longer than the board".into()));
        }
        if !place && (def.moves.is_empty() || def.rules.setup_rows == 0) {
            return Err(GsError::Invalid(
                "movement games need [[moves]] and setup_rows > 0".into(),
            ));
        }
        if !place && 2 * def.rules.setup_rows > def.height {
            return Err(GsError::Invalid("setup rows overlap".into()));
        }
        let mut vecs = Vec::new();
        for m in &def.moves {
            let (cm, cc) = match m.mode.as_str() {
                "move" => (true, false),
                "capture" => (false, true),
                "both" => (true, true),
                o => return Err(GsError::Invalid(format!("unknown move mode '{o}'"))),
            };
            if m.dx == 0 && m.dy == 0 {
                return Err(GsError::Invalid("zero move vector".into()));
            }
            vecs.push((m.dx, m.dy, m.slide, cm, cc));
        }
        let (w, h) = (def.width as i32, def.height as i32);
        let k = def.rules.win_line as i32;
        let mut windows = Vec::new();
        if k > 0 {
            for y in 0..h {
                for x in 0..w {
                    for (dx, dy) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
                        let (ex, ey) = (x + dx * (k - 1), y + dy * (k - 1));
                        if ex < 0 || ey < 0 || ex >= w || ey >= h {
                            continue;
                        }
                        for s in 0..k {
                            windows.push(((y + dy * s) * w + x + dx * s) as u16);
                        }
                    }
                }
            }
        }
        let mut setup = [0i8; MAX_CELLS];
        if !place {
            for r in 0..def.rules.setup_rows as i32 {
                for x in 0..w {
                    setup[(r * w + x) as usize] = 1;
                    setup[((h - 1 - r) * w + x) as usize] = -1;
                }
            }
        }
        Ok(Game {
            w,
            h,
            place,
            gravity: def.rules.gravity,
            win_line: def.rules.win_line,
            custodial,
            reach_goal: def.rules.reach_goal,
            max_plies: def.rules.max_plies,
            vecs,
            windows,
            setup,
        })
    }

    fn cells(&self) -> usize {
        (self.w * self.h) as usize
    }

    fn get(&self, b: &Cells, x: i32, y: i32) -> Option<i8> {
        (x >= 0 && y >= 0 && x < self.w && y < self.h).then(|| b[(y * self.w + x) as usize])
    }

    /// Player 1 (+1) moves toward increasing y, player 2 (-1) toward decreasing y.
    pub fn gen_moves(&self, b: &Cells, side: i8, out: &mut Vec<Mv>) {
        out.clear();
        if self.place {
            if self.gravity {
                for x in 0..self.w {
                    if let Some(y) = (0..self.h)
                        .rev()
                        .find(|&y| b[(y * self.w + x) as usize] == 0)
                    {
                        out.push(Mv {
                            from: PLACE,
                            to: (y * self.w + x) as u16,
                        });
                    }
                }
            } else {
                for (i, &c) in b.iter().enumerate().take(self.cells()) {
                    if c == 0 {
                        out.push(Mv {
                            from: PLACE,
                            to: i as u16,
                        });
                    }
                }
            }
            return;
        }
        for i in 0..self.cells() {
            if b[i] != side {
                continue;
            }
            let (x, y) = (i as i32 % self.w, i as i32 / self.w);
            for &(dx, dy, slide, cm, cc) in &self.vecs {
                let dy = dy * side as i32;
                let (mut tx, mut ty) = (x + dx, y + dy);
                while let Some(c) = self.get(b, tx, ty) {
                    let to = (ty * self.w + tx) as u16;
                    if c == 0 {
                        if cm {
                            out.push(Mv { from: i as u16, to });
                        }
                    } else {
                        if c == -side && cc {
                            out.push(Mv { from: i as u16, to });
                        }
                        break;
                    }
                    if !slide {
                        break;
                    }
                    tx += dx;
                    ty += dy;
                }
            }
        }
    }

    /// Apply a move; returns true if the mover wins immediately.
    pub fn apply(&self, b: &mut Cells, side: i8, m: Mv) -> bool {
        if m.from != PLACE {
            b[m.from as usize] = 0;
        }
        b[m.to as usize] = side;
        let (x, y) = (m.to as i32 % self.w, m.to as i32 / self.w);
        if self.custodial {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if self.get(b, x + dx, y + dy) == Some(-side)
                    && self.get(b, x + 2 * dx, y + 2 * dy) == Some(side)
                {
                    b[((y + dy) * self.w + x + dx) as usize] = 0;
                }
            }
        }
        if self.reach_goal && y == if side > 0 { self.h - 1 } else { 0 } {
            return true;
        }
        if self.win_line > 0 {
            for (dx, dy) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
                let mut run = 1;
                for dir in [1, -1] {
                    let (mut cx, mut cy) = (x + dx * dir, y + dy * dir);
                    while self.get(b, cx, cy) == Some(side) {
                        run += 1;
                        cx += dx * dir;
                        cy += dy * dir;
                    }
                }
                if run >= self.win_line {
                    return true;
                }
            }
        }
        !self.place && !b[..self.cells()].contains(&-side)
    }

    /// Static evaluation from `side`'s point of view.
    fn eval(&self, b: &Cells, side: i8) -> i32 {
        let mut s = 0i32;
        let k = self.win_line;
        if k > 0 {
            for win in self.windows.chunks_exact(k) {
                let (mut mine, mut theirs) = (0u32, 0u32);
                for &c in win {
                    match b[c as usize] {
                        0 => {}
                        v if v == side => mine += 1,
                        _ => theirs += 1,
                    }
                }
                if theirs == 0 && mine > 0 {
                    s += 1 << (2 * mine);
                } else if mine == 0 && theirs > 0 {
                    s -= 1 << (2 * theirs);
                }
            }
        }
        if !self.place {
            for (i, &v) in b.iter().enumerate().take(self.cells()) {
                if v == 0 {
                    continue;
                }
                let y = i as i32 / self.w;
                let adv = if v > 0 { y } else { self.h - 1 - y };
                let val = 20 + if self.reach_goal { adv * adv } else { 0 };
                s += if v == side { val } else { -val };
            }
        }
        s
    }

    /// Order moves best-first by one-ply static evaluation (stable insertion
    /// sort, no allocation). Alpha-beta returns the same exact values for
    /// any move order, so this only changes how much of the tree is pruned.
    fn order_moves(&self, b: &Cells, side: i8, buf: &mut [Mv]) {
        const MAX_MOVES: usize = MAX_CELLS * 8;
        if buf.len() > MAX_MOVES {
            return;
        }
        let mut keys = [0i32; MAX_MOVES];
        for (k, &m) in keys.iter_mut().zip(buf.iter()) {
            let mut nb = *b;
            *k = if self.apply(&mut nb, side, m) {
                INF
            } else {
                -self.eval(&nb, -side)
            };
        }
        for i in 1..buf.len() {
            let (k, m) = (keys[i], buf[i]);
            let mut j = i;
            while j > 0 && keys[j - 1] < k {
                keys[j] = keys[j - 1];
                buf[j] = buf[j - 1];
                j -= 1;
            }
            keys[j] = k;
            buf[j] = m;
        }
    }

    fn negamax(
        &self,
        b: &Cells,
        side: i8,
        depth: u32,
        mut alpha: i32,
        beta: i32,
        bufs: &mut [Vec<Mv>],
    ) -> i32 {
        if depth == 0 {
            return self.eval(b, side);
        }
        let (buf, rest) = bufs.split_first_mut().expect("buffer per depth");
        self.gen_moves(b, side, buf);
        if buf.is_empty() {
            return if self.place { 0 } else { -WIN };
        }
        if depth >= 2 && buf.len() > 1 {
            self.order_moves(b, side, buf);
        }
        let mut best = -INF;
        for &m in buf.iter() {
            let mut nb = *b;
            let score = if self.apply(&mut nb, side, m) {
                WIN + depth as i32
            } else {
                -self.negamax(&nb, -side, depth - 1, -beta, -alpha, rest)
            };
            best = best.max(score);
            alpha = alpha.max(score);
            if alpha >= beta {
                break;
            }
        }
        best
    }

    /// Pick a move for `side`: best negamax score, random among ties.
    pub fn best_move(
        &self,
        b: &Cells,
        side: i8,
        depth: u32,
        rng: &mut Rng,
        bufs: &mut [Vec<Mv>],
    ) -> Option<Mv> {
        let (root, rest) = bufs.split_first_mut()?;
        self.gen_moves(b, side, root);
        let (mut best, mut chosen, mut ties) = (-INF, None, 0u32);
        for &m in root.iter() {
            let mut nb = *b;
            let score = if self.apply(&mut nb, side, m) {
                WIN + depth as i32
            } else if depth <= 1 {
                -self.eval(&nb, -side)
            } else {
                // Scores below `best` are discarded unseen, so a null-window
                // lower bound of `best - 1` keeps every score >= best exact
                // (alpha-beta is exact inside the window) while pruning the
                // rest. The chosen move and RNG draws are unchanged.
                let alpha = if best == -INF { -INF } else { best - 1 };
                -self.negamax(&nb, -side, depth - 1, -INF, -alpha, rest)
            };
            if score > best {
                best = score;
                chosen = Some(m);
                ties = 1;
            } else if score == best {
                ties += 1;
                if rng.below(ties as usize) == 0 {
                    chosen = Some(m);
                }
            }
        }
        chosen
    }

    /// Play one game; returns +1 (first player wins), -1 or 0 (draw).
    pub fn play(&self, depth: u32, random_opening: u32, rng: &mut Rng) -> i8 {
        let mut b = self.setup;
        let mut bufs: Vec<Vec<Mv>> = (0..=depth.max(1))
            .map(|_| Vec::with_capacity(MAX_CELLS * 4))
            .collect();
        let mut side = 1i8;
        for ply in 0..self.max_plies {
            let m = if ply < random_opening {
                self.gen_moves(&b, side, &mut bufs[0]);
                if bufs[0].is_empty() {
                    None
                } else {
                    Some(bufs[0][rng.below(bufs[0].len())])
                }
            } else {
                self.best_move(&b, side, depth.max(1), rng, &mut bufs)
            };
            let Some(m) = m else {
                return if self.place { 0 } else { -side };
            };
            if self.apply(&mut b, side, m) {
                return side;
            }
            side = -side;
        }
        0
    }
}

const WIN: i32 = 1_000_000;
const INF: i32 = i32::MAX / 2;

#[derive(Debug, Clone, Serialize)]
pub struct SelfPlayReport {
    pub name: String,
    pub games: u32,
    pub depth: u32,
    pub first_wins: f64,
    pub second_wins: f64,
    pub draws: f64,
    pub first_player_advantage: f64,
    pub max_advantage: f64,
    pub max_draw: f64,
    pub failures: Vec<String>,
    pub pass: bool,
}

pub fn analyze(def: &GameDef, seed: u64, games: Option<u32>) -> GsResult<SelfPlayReport> {
    let game = Game::compile(def)?;
    let sp = &def.selfplay;
    let n = games.unwrap_or(sp.games).max(1);
    let results: Vec<i8> = (0..n as u64)
        .into_par_iter()
        .map(|i| game.play(sp.depth, sp.random_opening, &mut Rng::stream(seed, i)))
        .collect();
    let f = |v: i8| results.iter().filter(|r| **r == v).count() as f64 / n as f64;
    let (p1, p2, d) = (f(1), f(-1), f(0));
    let adv = p1 - p2;
    let mut failures = Vec::new();
    if adv.abs() > sp.max_advantage {
        failures.push(format!(
            "{} player advantage {:+.3} exceeds ±{:.3}",
            if adv > 0.0 { "first" } else { "second" },
            adv,
            sp.max_advantage
        ));
    }
    if d > sp.max_draw {
        failures.push(format!("draw rate {:.3} > {:.3}", d, sp.max_draw));
    }
    Ok(SelfPlayReport {
        name: def.name.clone(),
        games: n,
        depth: sp.depth,
        first_wins: p1,
        second_wins: p2,
        draws: d,
        first_player_advantage: adv,
        max_advantage: sp.max_advantage,
        max_draw: sp.max_draw,
        pass: failures.is_empty(),
        failures,
    })
}

pub fn render(r: &SelfPlayReport) -> String {
    let mut s = format!(
        "'{}': {} self-play games at depth {}\n  first player  {:.3}\n  second player {:.3}\n  draws         {:.3}\n  advantage     {:+.3} (max ±{:.2}), draw limit {:.2}\n",
        r.name, r.games, r.depth, r.first_wins, r.second_wins, r.draws,
        r.first_player_advantage, r.max_advantage, r.max_draw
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

    fn place_game(w: usize, h: usize, k: usize, depth: u32) -> GameDef {
        GameDef {
            name: "t".into(),
            width: w,
            height: h,
            rules: Rules {
                kind: "place".into(),
                gravity: false,
                win_line: k,
                capture: "none".into(),
                reach_goal: false,
                setup_rows: 0,
                max_plies: (w * h) as u32,
            },
            moves: vec![],
            selfplay: SelfPlay {
                games: 8,
                depth,
                random_opening: 0,
                max_advantage: 0.2,
                max_draw: 0.5,
            },
        }
    }

    #[test]
    fn finds_immediate_win_and_detects_lines() {
        let g = Game::compile(&place_game(3, 3, 3, 2)).unwrap();
        let mut b = [0i8; MAX_CELLS];
        b[0] = 1;
        b[1] = 1;
        b[3] = -1;
        b[4] = -1;
        let mut bufs = vec![Vec::new(); 3];
        let mut rng = Rng::new(1);
        let m = g.best_move(&b, 1, 2, &mut rng, &mut bufs).unwrap();
        assert_eq!(m.to, 2);
        assert!(g.apply(&mut b, 1, m));
    }

    /// Plain minimax without pruning or ordering, as a reference.
    fn minimax(g: &Game, b: &Cells, side: i8, depth: u32) -> i32 {
        if depth == 0 {
            return g.eval(b, side);
        }
        let mut moves = Vec::new();
        g.gen_moves(b, side, &mut moves);
        if moves.is_empty() {
            return if g.place { 0 } else { -WIN };
        }
        moves
            .iter()
            .map(|&m| {
                let mut nb = *b;
                if g.apply(&mut nb, side, m) {
                    WIN + depth as i32
                } else {
                    -minimax(g, &nb, -side, depth - 1)
                }
            })
            .max()
            .unwrap()
    }

    #[test]
    fn ordered_alpha_beta_matches_plain_minimax() {
        let mut def = place_game(4, 4, 3, 4);
        def.rules.capture = "custodial".into();
        let g = Game::compile(&def).unwrap();
        let mut rng = Rng::new(9);
        let mut bufs = vec![Vec::new(); 6];
        for _ in 0..40 {
            let mut b = [0i8; MAX_CELLS];
            let mut side = 1i8;
            for _ in 0..rng.below(6) {
                let mut moves = Vec::new();
                g.gen_moves(&b, side, &mut moves);
                let m = moves[rng.below(moves.len())];
                if g.apply(&mut b, side, m) {
                    break;
                }
                side = -side;
            }
            for depth in 1..=4 {
                let ab = g.negamax(&b, side, depth, -INF, INF, &mut bufs);
                assert_eq!(ab, minimax(&g, &b, side, depth));
            }
        }
    }

    #[test]
    fn perfect_three_by_three_play_draws() {
        let r = analyze(&place_game(3, 3, 3, 9), 1, Some(4)).unwrap();
        assert_eq!(r.draws, 1.0);
        assert!(!r.pass);
    }

    #[test]
    fn movement_and_custodial_capture() {
        let mut def = place_game(4, 4, 0, 2);
        def.rules.kind = "move".into();
        def.rules.setup_rows = 1;
        def.rules.capture = "custodial".into();
        def.moves = vec![MoveVec {
            dx: 0,
            dy: 1,
            slide: false,
            mode: "move".into(),
        }];
        let g = Game::compile(&def).unwrap();
        let mut moves = Vec::new();
        g.gen_moves(&g.setup, 1, &mut moves);
        assert_eq!(moves.len(), 4);
        let mut b = [0i8; MAX_CELLS];
        b[5] = 1; // (1,1)
        b[6] = -1; // (2,1)
        b[3] = 1; // (3,0) moves down to (3,1), flanking (2,1)
        g.apply(&mut b, 1, Mv { from: 3, to: 7 });
        assert_eq!(b[6], 0);
    }
}
