//! Flow fields for many-agent movement: integration field (multi-source Dijkstra from
//! the goals) and a direction field pointing every cell down the cost gradient.

use crate::common::{Grid, Rng, DIRS8};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

pub const DIR_NONE: u8 = 255;
pub const DIR_GOAL: u8 = 254;

#[derive(Clone, Copy)]
struct Item(f64, u32);
impl PartialEq for Item {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Item {}
impl PartialOrd for Item {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Item {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
    }
}

/// Integration + direction field. Buffers are reused across `compute` calls.
pub struct FlowField {
    pub width: usize,
    pub height: usize,
    pub eight: bool,
    /// Cost-to-goal; `f64::INFINITY` for unreachable/blocked cells.
    pub dist: Vec<f64>,
    /// Index into [`DIRS8`], or [`DIR_GOAL`] / [`DIR_NONE`].
    pub dir: Vec<u8>,
    heap: BinaryHeap<Item>,
}

#[derive(Debug, Serialize)]
pub struct FieldStats {
    pub walkable: usize,
    pub reachable: usize,
    pub unreachable: usize,
    pub max_cost: f64,
    pub mean_cost: f64,
}

impl FlowField {
    pub fn new(grid: &Grid, eight: bool) -> Self {
        let n = grid.width * grid.height;
        FlowField {
            width: grid.width,
            height: grid.height,
            eight,
            dist: vec![f64::INFINITY; n],
            dir: vec![DIR_NONE; n],
            heap: BinaryHeap::with_capacity(n / 4 + 16),
        }
    }

    pub fn compute(&mut self, grid: &Grid, goals: &[(usize, usize)]) {
        self.dist.iter_mut().for_each(|d| *d = f64::INFINITY);
        self.dir.iter_mut().for_each(|d| *d = DIR_NONE);
        self.heap.clear();
        for &(x, y) in goals {
            let i = grid.idx(x, y);
            if grid.cost[i] != 0 {
                self.dist[i] = 0.0;
                self.dir[i] = DIR_GOAL;
                self.heap.push(Item(0.0, i as u32));
            }
        }
        let ndirs = if self.eight { 8 } else { 4 };
        while let Some(Item(d, i)) = self.heap.pop() {
            let i = i as usize;
            if d > self.dist[i] {
                continue;
            }
            let (x, y) = grid.xy(i);
            // A neighbour c moving into i pays cost[i] * step; the move must be legal from c.
            let enter = grid.cost[i] as f64;
            for (k, &(dx, dy)) in DIRS8[..ndirs].iter().enumerate() {
                let (cx, cy) = (x as i32 - dx, y as i32 - dy);
                if !grid.open(cx, cy) {
                    continue;
                }
                let diag = dx != 0 && dy != 0;
                if diag && !(grid.open(cx + dx, cy) && grid.open(cx, cy + dy)) {
                    continue;
                }
                let step = if diag { crate::common::SQRT2 } else { 1.0 };
                let ci = grid.idx(cx as usize, cy as usize);
                let nd = d + enter * step;
                if nd < self.dist[ci] - 1e-12 {
                    self.dist[ci] = nd;
                    self.dir[ci] = k as u8;
                    self.heap.push(Item(nd, ci as u32));
                }
            }
        }
    }

    /// Next cell when following the field from (x, y), or `None` at goal / unreachable.
    #[inline]
    pub fn next(&self, x: usize, y: usize) -> Option<(usize, usize)> {
        let d = self.dir[y * self.width + x];
        if d >= DIR_GOAL {
            return None;
        }
        let (dx, dy) = DIRS8[d as usize];
        Some(((x as i32 + dx) as usize, (y as i32 + dy) as usize))
    }

    /// Unit direction vector of a cell (0,0 at goal or unreachable).
    #[inline]
    pub fn vector(&self, x: usize, y: usize) -> (f64, f64) {
        let d = self.dir[y * self.width + x];
        if d >= DIR_GOAL {
            return (0.0, 0.0);
        }
        let (dx, dy) = DIRS8[d as usize];
        let l = ((dx * dx + dy * dy) as f64).sqrt();
        (dx as f64 / l, dy as f64 / l)
    }

    pub fn stats(&self, grid: &Grid) -> FieldStats {
        let walkable = grid.walkable_count();
        let finite: Vec<f64> = self
            .dist
            .iter()
            .copied()
            .filter(|d| d.is_finite())
            .collect();
        let reachable = finite.len();
        FieldStats {
            walkable,
            reachable,
            unreachable: walkable - reachable,
            max_cost: finite.iter().copied().fold(0.0, f64::max),
            mean_cost: if reachable > 0 {
                finite.iter().sum::<f64>() / reachable as f64
            } else {
                0.0
            },
        }
    }

    /// Follows the field from every reachable cell and verifies the cost strictly decreases
    /// (i.e. no loops or dead ends). Returns the number of violating cells.
    pub fn verify(&self) -> usize {
        let mut bad = 0;
        for y in 0..self.height {
            for x in 0..self.width {
                let i = y * self.width + x;
                if !self.dist[i].is_finite() || self.dir[i] == DIR_GOAL {
                    continue;
                }
                match self.next(x, y) {
                    Some((nx, ny)) if self.dist[ny * self.width + nx] < self.dist[i] => {}
                    _ => bad += 1,
                }
            }
        }
        bad
    }

    pub fn render(&self, grid: &Grid) -> String {
        const ARROWS: [char; 8] = ['>', '<', 'v', '^', '\\', '/', '/', '\\'];
        let mut s = String::with_capacity((self.width + 1) * self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                let i = y * self.width + x;
                s.push(match self.dir[i] {
                    _ if grid.cost[i] == 0 => '#',
                    DIR_GOAL => 'G',
                    DIR_NONE => '?',
                    d => ARROWS[d as usize],
                });
            }
            s.push('\n');
        }
        s
    }
}

#[derive(Debug, Serialize)]
pub struct AgentRun {
    pub agents: usize,
    pub arrived: usize,
    pub mean_steps: f64,
    pub max_steps: usize,
}

/// Drops `n` agents on random reachable cells and walks them down the field.
pub fn run_agents(ff: &FlowField, grid: &Grid, n: usize, seed: u64) -> AgentRun {
    let reachable: Vec<usize> = (0..ff.dist.len())
        .filter(|&i| ff.dist[i].is_finite())
        .collect();
    let mut rng = Rng::new(seed);
    let (mut arrived, mut total, mut max) = (0, 0, 0);
    let limit = grid.width * grid.height;
    for _ in 0..n {
        if reachable.is_empty() {
            break;
        }
        let (mut x, mut y) = grid.xy(reachable[rng.below(reachable.len())]);
        let mut steps = 0;
        while let Some((nx, ny)) = ff.next(x, y) {
            x = nx;
            y = ny;
            steps += 1;
            if steps > limit {
                break;
            }
        }
        if ff.dir[grid.idx(x, y)] == DIR_GOAL {
            arrived += 1;
        }
        total += steps;
        max = max.max(steps);
    }
    AgentRun {
        agents: n,
        arrived,
        mean_steps: if n > 0 { total as f64 / n as f64 } else { 0.0 },
        max_steps: max,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_descends_to_goal() {
        let g = Grid::parse("....#....\n.##.#.##.\n.#.....#.\n.#.###.#G\n.........\n").unwrap();
        let mut ff = FlowField::new(&g, true);
        ff.compute(&g, &[g.marker('G').unwrap()]);
        assert_eq!(ff.verify(), 0);
        let s = ff.stats(&g);
        assert_eq!(s.unreachable, 0);
        let r = run_agents(&ff, &g, 50, 3);
        assert_eq!(r.arrived, 50);
    }

    #[test]
    fn detects_unreachable_and_respects_weights() {
        let g = Grid::parse("G.9.\n....\n##.#\n.###\n").unwrap();
        let mut ff = FlowField::new(&g, false);
        ff.compute(&g, &[(0, 0)]);
        let s = ff.stats(&g);
        assert_eq!(s.unreachable, 1); // bottom-left pocket
                                      // From (3,0) going left through the 9 costs 11; detouring via row 1 costs 5.
        assert_eq!(ff.next(3, 0), Some((3, 1)));
        assert!((ff.dist[g.idx(3, 0)] - 5.0).abs() < 1e-9);
    }
}
