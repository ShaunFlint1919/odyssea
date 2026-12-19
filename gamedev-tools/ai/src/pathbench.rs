//! Grid pathfinding: Dijkstra, A* and Jump Point Search with reusable buffers,
//! plus a scenario benchmark that checks optimality.

use crate::common::{octile, Grid, DIRS8, SQRT2};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Algo {
    Dijkstra,
    Astar,
    Jps,
}

impl Algo {
    pub fn name(self) -> &'static str {
        match self {
            Algo::Dijkstra => "dijkstra",
            Algo::Astar => "astar",
            Algo::Jps => "jps",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    f: f64,
    g: f64,
    node: u32,
}
impl PartialEq for Entry {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Entry {
    // Min-heap on f, ties broken towards larger g (deeper nodes), then node id.
    fn cmp(&self, o: &Self) -> Ordering {
        o.f.total_cmp(&self.f)
            .then(self.g.total_cmp(&o.g))
            .then(o.node.cmp(&self.node))
    }
}

/// Result of a single query.
#[derive(Debug, Clone, Serialize)]
pub struct PathResult {
    pub cost: f64,
    /// Waypoints (every tile for Dijkstra/A*, jump points for JPS).
    pub path: Vec<(usize, usize)>,
    pub expanded: usize,
}

/// Per-node search state, kept together so one cache line serves every check.
#[derive(Debug, Clone, Copy)]
struct NodeState {
    g: f64,
    parent: u32,
    /// Generation in which `g`/`parent` were last written.
    seen: u32,
    /// Generation in which the node was closed.
    closed: u32,
}

/// Reusable search context: buffers are allocated once per map and invalidated with a
/// generation counter, so repeated queries do not allocate in the hot loop.
/// Per-map data (legal-move masks, minimum tile cost) is cached and rebuilt only when
/// the grid passed to [`Searcher::find`] differs from the one it was computed for.
pub struct Searcher {
    state: Vec<NodeState>,
    generation: u32,
    open: BinaryHeap<Entry>,
    /// Copy of the costs the cached data below was computed from.
    snapshot: Vec<u8>,
    snapshot_width: usize,
    min_cost: u8,
    /// Legal-move masks (bit k = `DIRS8[k]`) for 4- and 8-connectivity, built lazily.
    masks: [Vec<u8>; 2],
    masks_ok: [bool; 2],
}

impl Searcher {
    pub fn new(grid: &Grid) -> Self {
        let n = grid.width * grid.height;
        Searcher {
            state: vec![
                NodeState {
                    g: 0.0,
                    parent: u32::MAX,
                    seen: 0,
                    closed: 0,
                };
                n
            ],
            generation: 0,
            open: BinaryHeap::with_capacity(1024),
            snapshot: Vec::new(),
            snapshot_width: usize::MAX,
            min_cost: 1,
            masks: [Vec::new(), Vec::new()],
            masks_ok: [false; 2],
        }
    }

    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.state.iter_mut().for_each(|s| {
                s.seen = 0;
                s.closed = 0;
            });
            self.generation = 1;
        }
        self.open.clear();
    }

    /// Refreshes the per-map cache if `grid` is not the grid it was computed for.
    fn sync_map(&mut self, grid: &Grid) {
        if self.snapshot_width != grid.width || self.snapshot != grid.cost {
            self.snapshot.clear();
            self.snapshot.extend_from_slice(&grid.cost);
            self.snapshot_width = grid.width;
            self.min_cost = grid.min_cost();
            self.masks_ok = [false; 2];
        }
    }

    fn ensure_masks(&mut self, grid: &Grid, eight: bool) {
        let k = usize::from(eight);
        if !self.masks_ok[k] {
            crate::common::neighbor_masks_into(grid, eight, &mut self.masks[k]);
            self.masks_ok[k] = true;
        }
    }

    #[inline]
    fn relax(&mut self, node: usize, g: f64, h: f64, parent: usize) {
        let gen = self.generation;
        let st = &mut self.state[node];
        if st.closed == gen {
            return;
        }
        if st.seen != gen || g < st.g - 1e-12 {
            st.seen = gen;
            st.g = g;
            st.parent = parent as u32;
            self.open.push(Entry {
                f: g + h,
                g,
                node: node as u32,
            });
        }
    }

    /// Runs a query. JPS requires a uniform-cost, 8-connected grid.
    pub fn find(
        &mut self,
        grid: &Grid,
        algo: Algo,
        eight: bool,
        start: (usize, usize),
        goal: (usize, usize),
    ) -> Option<PathResult> {
        self.reset();
        let s = grid.idx(start.0, start.1);
        let t = grid.idx(goal.0, goal.1);
        if grid.cost[s] == 0 || grid.cost[t] == 0 {
            return None;
        }
        self.sync_map(grid);
        let hscale = self.min_cost as f64;
        let heur = |x: usize, y: usize| -> f64 {
            match algo {
                Algo::Dijkstra => 0.0,
                _ if eight => octile(x, y, goal.0, goal.1) * hscale,
                _ => (x.abs_diff(goal.0) + y.abs_diff(goal.1)) as f64 * hscale,
            }
        };
        if algo != Algo::Jps {
            self.ensure_masks(grid, eight);
        }
        let mk = usize::from(eight);
        let w = grid.width as isize;
        let offs: [isize; 8] =
            std::array::from_fn(|k| DIRS8[k].1 as isize * w + DIRS8[k].0 as isize);
        self.relax(s, 0.0, heur(start.0, start.1), s);
        let mut expanded = 0;
        while let Some(Entry { g, node, .. }) = self.open.pop() {
            let node = node as usize;
            let st = self.state[node];
            if st.closed == self.generation || g > st.g + 1e-12 {
                continue;
            }
            self.state[node].closed = self.generation;
            expanded += 1;
            if node == t {
                return Some(self.build(grid, s, t, expanded));
            }
            let (x, y) = grid.xy(node);
            if algo == Algo::Jps {
                self.expand_jps(grid, node, x, y, g, goal, &heur);
            } else {
                // Same neighbour order as `Grid::for_each_neighbor` (ascending DIRS8 index).
                let mut bits = self.masks[mk][node];
                while bits != 0 {
                    let k = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let ni = (node as isize + offs[k]) as usize;
                    let step = if k >= 4 { SQRT2 } else { 1.0 };
                    let ng = g + step * grid.cost[ni] as f64;
                    let (nx, ny) = (
                        (x as i32 + DIRS8[k].0) as usize,
                        (y as i32 + DIRS8[k].1) as usize,
                    );
                    self.relax(ni, ng, heur(nx, ny), node);
                }
            }
        }
        None
    }

    fn build(&self, grid: &Grid, s: usize, t: usize, expanded: usize) -> PathResult {
        let mut path = vec![grid.xy(t)];
        let mut cur = t;
        while cur != s {
            cur = self.state[cur].parent as usize;
            path.push(grid.xy(cur));
        }
        path.reverse();
        PathResult {
            cost: self.state[t].g,
            path,
            expanded,
        }
    }

    fn expand_jps(
        &mut self,
        grid: &Grid,
        node: usize,
        x: usize,
        y: usize,
        g: f64,
        goal: (usize, usize),
        heur: &impl Fn(usize, usize) -> f64,
    ) {
        let (xi, yi) = (x as i32, y as i32);
        let p = self.state[node].parent as usize;
        let mut dirs = [(0i32, 0i32); 8];
        let mut nd = 0;
        if p == node {
            // Start node: every legal direction.
            grid.for_each_neighbor(x, y, true, |nx, ny, _| {
                dirs[nd] = (nx as i32 - xi, ny as i32 - yi);
                nd += 1;
            });
        } else {
            let (px, py) = grid.xy(p);
            let dx = (xi - px as i32).signum();
            let dy = (yi - py as i32).signum();
            nd = pruned_dirs(grid, xi, yi, dx, dy, &mut dirs);
        }
        for &(dx, dy) in &dirs[..nd] {
            if let Some((jx, jy)) = jump(grid, xi + dx, yi + dy, dx, dy, goal) {
                let ji = grid.idx(jx as usize, jy as usize);
                let ng = g + octile(x, y, jx as usize, jy as usize);
                self.relax(ji, ng, heur(jx as usize, jy as usize), node);
            }
        }
    }
}

/// Natural + forced neighbour directions for JPS without corner cutting.
fn pruned_dirs(grid: &Grid, x: i32, y: i32, dx: i32, dy: i32, out: &mut [(i32, i32); 8]) -> usize {
    let mut n = 0;
    let mut push = |d: (i32, i32)| {
        if !out[..n].contains(&d) {
            out[n] = d;
            n += 1;
        }
    };
    if dx != 0 && dy != 0 {
        let v = grid.open(x, y + dy);
        let h = grid.open(x + dx, y);
        if v {
            push((0, dy));
        }
        if h {
            push((dx, 0));
        }
        if v && h && grid.open(x + dx, y + dy) {
            push((dx, dy));
        }
    } else if dx != 0 {
        let next = grid.open(x + dx, y);
        let up = grid.open(x, y + 1);
        let down = grid.open(x, y - 1);
        if next {
            push((dx, 0));
            if up && grid.open(x + dx, y + 1) {
                push((dx, 1));
            }
            if down && grid.open(x + dx, y - 1) {
                push((dx, -1));
            }
        }
        if up {
            push((0, 1));
        }
        if down {
            push((0, -1));
        }
    } else {
        let next = grid.open(x, y + dy);
        let right = grid.open(x + 1, y);
        let left = grid.open(x - 1, y);
        if next {
            push((0, dy));
            if right && grid.open(x + 1, y + dy) {
                push((1, dy));
            }
            if left && grid.open(x - 1, y + dy) {
                push((-1, dy));
            }
        }
        if right {
            push((1, 0));
        }
        if left {
            push((-1, 0));
        }
    }
    n
}

/// Straight jump (iterative).
fn jump_straight(grid: &Grid, mut x: i32, mut y: i32, dx: i32, dy: i32, goal: (i32, i32)) -> bool {
    loop {
        if !grid.open(x, y) {
            return false;
        }
        if (x, y) == goal {
            return true;
        }
        if dx != 0 {
            if (grid.open(x, y - 1) && !grid.open(x - dx, y - 1))
                || (grid.open(x, y + 1) && !grid.open(x - dx, y + 1))
            {
                return true;
            }
        } else if (grid.open(x - 1, y) && !grid.open(x - 1, y - dy))
            || (grid.open(x + 1, y) && !grid.open(x + 1, y - dy))
        {
            return true;
        }
        x += dx;
        y += dy;
    }
}

/// Returns the next jump point from (x, y) moving in (dx, dy), if any.
fn jump(
    grid: &Grid,
    mut x: i32,
    mut y: i32,
    dx: i32,
    dy: i32,
    goal: (usize, usize),
) -> Option<(i32, i32)> {
    let goal = (goal.0 as i32, goal.1 as i32);
    if dx == 0 || dy == 0 {
        // Straight: walk until a jump point is found.
        loop {
            if !grid.open(x, y) {
                return None;
            }
            if jump_straight_here(grid, x, y, dx, dy, goal) {
                return Some((x, y));
            }
            x += dx;
            y += dy;
        }
    }
    loop {
        if !grid.open(x, y) {
            return None;
        }
        if (x, y) == goal {
            return Some((x, y));
        }
        if jump_straight(grid, x + dx, y, dx, 0, goal)
            || jump_straight(grid, x, y + dy, 0, dy, goal)
        {
            return Some((x, y));
        }
        if !(grid.open(x + dx, y) && grid.open(x, y + dy)) {
            return None;
        }
        x += dx;
        y += dy;
    }
}

/// Is (x, y) a jump point for a straight move? (goal or has a forced neighbour)
fn jump_straight_here(grid: &Grid, x: i32, y: i32, dx: i32, dy: i32, goal: (i32, i32)) -> bool {
    if (x, y) == goal {
        return true;
    }
    if dx != 0 {
        (grid.open(x, y - 1) && !grid.open(x - dx, y - 1))
            || (grid.open(x, y + 1) && !grid.open(x - dx, y + 1))
    } else {
        (grid.open(x - 1, y) && !grid.open(x - 1, y - dy))
            || (grid.open(x + 1, y) && !grid.open(x + 1, y - dy))
    }
}

/// Recomputes the cost of a waypoint path (validates every step is legal).
pub fn path_cost(grid: &Grid, path: &[(usize, usize)], eight: bool) -> Option<f64> {
    let mut cost = 0.0;
    for w in path.windows(2) {
        let (mut x, mut y) = (w[0].0 as i32, w[0].1 as i32);
        let (tx, ty) = (w[1].0 as i32, w[1].1 as i32);
        let (dx, dy) = ((tx - x).signum(), (ty - y).signum());
        if dx != 0 && dy != 0 && ((tx - x).abs() != (ty - y).abs() || !eight) {
            return None;
        }
        while (x, y) != (tx, ty) {
            if dx != 0 && dy != 0 && !(grid.open(x + dx, y) && grid.open(x, y + dy)) {
                return None;
            }
            x += dx;
            y += dy;
            if !grid.open(x, y) {
                return None;
            }
            let step = if dx != 0 && dy != 0 { SQRT2 } else { 1.0 };
            cost += step * grid.cost[grid.idx(x as usize, y as usize)] as f64;
        }
    }
    Some(cost)
}

/// Scenario file (JSON).
#[derive(Debug, Deserialize)]
pub struct Scenario {
    pub map: String,
    #[serde(default = "default_conn")]
    pub connectivity: u8,
    pub cases: Vec<Case>,
}
fn default_conn() -> u8 {
    8
}

#[derive(Debug, Deserialize)]
pub struct Case {
    pub start: (usize, usize),
    pub goal: (usize, usize),
    /// Known optimal cost; `null` means the goal must be unreachable.
    pub optimal: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct CaseReport {
    pub case: usize,
    pub algo: &'static str,
    pub cost: Option<f64>,
    pub optimal: Option<f64>,
    pub expanded: usize,
    pub micros: u128,
    pub ok: bool,
    pub problem: Option<String>,
}

/// Checks a search outcome against the expected optimum.
pub fn judge(
    grid: &Grid,
    eight: bool,
    res: &Option<PathResult>,
    optimal: Option<f64>,
    eps: f64,
) -> Option<String> {
    match (res, optimal) {
        (None, None) => None,
        (None, Some(o)) => Some(format!("no path found, expected cost {o:.4}")),
        (Some(r), None) => Some(format!(
            "found path of cost {:.4} but goal should be unreachable",
            r.cost
        )),
        (Some(r), Some(o)) => {
            match path_cost(grid, &r.path, eight) {
                None => return Some("returned path is not walkable".into()),
                Some(c) if (c - r.cost).abs() > eps => {
                    return Some(format!("reported cost {:.4} != walked cost {c:.4}", r.cost))
                }
                _ => {}
            }
            if r.cost > o + eps {
                Some(format!("suboptimal: {:.4} > optimal {o:.4}", r.cost))
            } else if r.cost < o - eps {
                Some(format!(
                    "cost {:.4} beats stated optimum {o:.4} (bad scenario?)",
                    r.cost
                ))
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(s: &str) -> Grid {
        Grid::parse(s).unwrap()
    }

    #[test]
    fn all_algorithms_agree_on_open_map() {
        let g = grid("..........\n..####....\n.....#....\n.....#....\n..........\n");
        let mut s = Searcher::new(&g);
        let a = s
            .find(&g, Algo::Dijkstra, true, (0, 0), (9, 4))
            .unwrap()
            .cost;
        let b = s.find(&g, Algo::Astar, true, (0, 0), (9, 4)).unwrap().cost;
        let c = s.find(&g, Algo::Jps, true, (0, 0), (9, 4)).unwrap();
        assert!(
            (a - b).abs() < 1e-9 && (a - c.cost).abs() < 1e-9,
            "{a} {b} {}",
            c.cost
        );
        assert!((path_cost(&g, &c.path, true).unwrap() - a).abs() < 1e-9);
    }

    #[test]
    fn jps_matches_astar_on_maze() {
        let g = grid("S..#......\n.#.#.####.\n.#...#....\n.####.#.#.\n......#.#G\n.####...#.\n");
        let mut s = Searcher::new(&g);
        for &(sx, sy, tx, ty) in &[(0, 0, 9, 4), (9, 5, 0, 5), (4, 0, 7, 3), (2, 2, 9, 0)] {
            let a = s
                .find(&g, Algo::Astar, true, (sx, sy), (tx, ty))
                .map(|r| r.cost);
            let j = s
                .find(&g, Algo::Jps, true, (sx, sy), (tx, ty))
                .map(|r| r.cost);
            match (a, j) {
                (Some(a), Some(j)) => assert!((a - j).abs() < 1e-9, "{a} vs {j}"),
                (a, j) => assert_eq!(a.is_some(), j.is_some()),
            }
        }
    }

    #[test]
    fn weighted_and_four_connected() {
        let g = grid(".9.\n...\n");
        let mut s = Searcher::new(&g);
        let r = s.find(&g, Algo::Astar, false, (0, 0), (2, 0)).unwrap();
        assert!((r.cost - 4.0).abs() < 1e-9); // around the 9: down, right, right, up
        assert!(s.find(&g, Algo::Astar, false, (0, 0), (0, 0)).unwrap().cost == 0.0);
    }

    #[test]
    fn unreachable_and_judge() {
        let g = grid(".#.\n.#.\n");
        let mut s = Searcher::new(&g);
        let r = s.find(&g, Algo::Astar, true, (0, 0), (2, 1));
        assert!(r.is_none());
        assert!(judge(&g, true, &r, None, 1e-6).is_none());
        assert!(judge(&g, true, &r, Some(3.0), 1e-6).is_some());
    }

    #[test]
    fn jps_and_astar_match_dijkstra_on_random_maps() {
        let mut rng = crate::common::Rng::new(42);
        for _ in 0..40 {
            let (w, h) = (24, 16);
            let mut g = Grid::new(w, h, 1);
            for c in g.cost.iter_mut() {
                if rng.next_f64() < 0.3 {
                    *c = 0;
                }
            }
            let mut s = Searcher::new(&g);
            for _ in 0..10 {
                let a = (rng.below(w), rng.below(h));
                let b = (rng.below(w), rng.below(h));
                let d = s.find(&g, Algo::Dijkstra, true, a, b).map(|r| r.cost);
                let st = s.find(&g, Algo::Astar, true, a, b).map(|r| r.cost);
                let j = s.find(&g, Algo::Jps, true, a, b);
                assert_eq!(d.is_some(), j.is_some());
                if let (Some(d), Some(st), Some(j)) = (d, st, j) {
                    assert!(
                        (d - st).abs() < 1e-9 && (d - j.cost).abs() < 1e-9,
                        "{d} {st} {}",
                        j.cost
                    );
                    assert!((path_cost(&g, &j.path, true).unwrap() - d).abs() < 1e-9);
                }
            }
        }
    }
}
