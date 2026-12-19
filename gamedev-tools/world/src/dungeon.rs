//! Roguelike dungeon generator: BSP rooms, MST corridors plus extra loops, doors,
//! and a connectivity guarantee verified by flood fill.

use crate::common::{Grid, Rng, N4};
use serde::Serialize;

pub const WALL: char = '#';
pub const FLOOR: char = '.';
pub const DOOR: char = '+';
pub const CORRIDOR: char = ',';

#[derive(Debug, Clone)]
pub struct DungeonParams {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    /// Minimum BSP leaf size (cells).
    pub min_leaf: usize,
    pub min_room: usize,
    /// Probability of adding each non-MST neighbour edge as a loop.
    pub loop_chance: f64,
}

impl Default for DungeonParams {
    fn default() -> Self {
        DungeonParams {
            width: 64,
            height: 40,
            seed: 1,
            min_leaf: 10,
            min_room: 4,
            loop_chance: 0.15,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct Room {
    pub id: usize,
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Room {
    pub fn center(&self) -> (usize, usize) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Corridor {
    pub a: usize,
    pub b: usize,
    pub kind: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Dungeon {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    pub rooms: Vec<Room>,
    pub corridors: Vec<Corridor>,
    pub doors: Vec<(usize, usize)>,
    pub connected: bool,
    #[serde(skip)]
    pub map: Grid<char>,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Recursively split `r` into leaves no smaller than `min_leaf`.
fn bsp(r: Rect, min_leaf: usize, rng: &mut Rng, out: &mut Vec<Rect>) {
    let can_h = r.h >= min_leaf * 2;
    let can_v = r.w >= min_leaf * 2;
    if !can_h && !can_v {
        out.push(r);
        return;
    }
    let split_vertical = if can_h && can_v {
        if r.w as f64 > r.h as f64 * 1.25 {
            true
        } else if r.h as f64 > r.w as f64 * 1.25 {
            false
        } else {
            rng.below(2) == 0
        }
    } else {
        can_v
    };
    if split_vertical {
        let cut = rng.range_i(min_leaf as i64, (r.w - min_leaf) as i64) as usize;
        bsp(Rect { w: cut, ..r }, min_leaf, rng, out);
        bsp(
            Rect {
                x: r.x + cut,
                w: r.w - cut,
                ..r
            },
            min_leaf,
            rng,
            out,
        );
    } else {
        let cut = rng.range_i(min_leaf as i64, (r.h - min_leaf) as i64) as usize;
        bsp(Rect { h: cut, ..r }, min_leaf, rng, out);
        bsp(
            Rect {
                y: r.y + cut,
                h: r.h - cut,
                ..r
            },
            min_leaf,
            rng,
            out,
        );
    }
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// A room-index pair.
pub type EdgeList = Vec<(usize, usize)>;

/// Kruskal MST over the complete room graph (Manhattan distance between centres).
/// Returns (mst_edges, remaining_edges sorted by length).
pub fn mst_edges(rooms: &[Room]) -> (EdgeList, EdgeList) {
    let mut edges = Vec::new();
    for i in 0..rooms.len() {
        for j in i + 1..rooms.len() {
            let (ax, ay) = rooms[i].center();
            let (bx, by) = rooms[j].center();
            let d = ax.abs_diff(bx) + ay.abs_diff(by);
            edges.push((d, i, j));
        }
    }
    edges.sort_unstable();
    let mut parent: Vec<usize> = (0..rooms.len()).collect();
    let (mut tree, mut rest) = (Vec::new(), Vec::new());
    for (_, i, j) in edges {
        let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
        if ri != rj {
            parent[ri] = rj;
            tree.push((i, j));
        } else {
            rest.push((i, j));
        }
    }
    (tree, rest)
}

fn carve_corridor(
    map: &mut Grid<char>,
    a: (usize, usize),
    b: (usize, usize),
    horizontal_first: bool,
) {
    let mut carve = |x: usize, y: usize| {
        if *map.get(x, y) == WALL {
            map.set(x, y, CORRIDOR);
        }
    };
    let (ax, ay) = a;
    let (bx, by) = b;
    // Horizontal leg runs along `hy`, vertical leg along `vx`.
    let (hy, vx) = if horizontal_first { (ay, bx) } else { (by, ax) };
    for x in ax.min(bx)..=ax.max(bx) {
        carve(x, hy);
    }
    for y in ay.min(by)..=ay.max(by) {
        carve(vx, y);
    }
}

/// Count passable cells reachable from `start` (4-connected).
pub fn flood_count(map: &Grid<char>, start: (usize, usize)) -> usize {
    let mut seen = vec![false; map.data.len()];
    let mut stack = vec![start];
    seen[map.idx(start.0, start.1)] = true;
    let mut n = 0;
    while let Some((x, y)) = stack.pop() {
        n += 1;
        for (ox, oy) in N4 {
            let (nx, ny) = (x as i64 + ox, y as i64 + oy);
            if !map.in_bounds(nx, ny) {
                continue;
            }
            let (nx, ny) = (nx as usize, ny as usize);
            let i = map.idx(nx, ny);
            if !seen[i] && *map.get(nx, ny) != WALL {
                seen[i] = true;
                stack.push((nx, ny));
            }
        }
    }
    n
}

pub fn generate(p: &DungeonParams) -> Dungeon {
    let mut rng = Rng::new(p.seed);
    let mut leaves = Vec::new();
    bsp(
        Rect {
            x: 1,
            y: 1,
            w: p.width.saturating_sub(2),
            h: p.height.saturating_sub(2),
        },
        p.min_leaf.max(p.min_room + 2),
        &mut rng,
        &mut leaves,
    );
    let mut map = Grid::new(p.width, p.height, WALL);
    let mut rooms = Vec::new();
    for leaf in leaves {
        // Leave a 1-cell wall margin inside the leaf.
        let max_w = leaf.w.saturating_sub(2);
        let max_h = leaf.h.saturating_sub(2);
        if max_w < p.min_room || max_h < p.min_room {
            continue;
        }
        let w = rng.range_i(p.min_room as i64, max_w as i64) as usize;
        let h = rng.range_i(p.min_room as i64, max_h as i64) as usize;
        let x = leaf.x + 1 + rng.below(max_w - w + 1);
        let y = leaf.y + 1 + rng.below(max_h - h + 1);
        let room = Room {
            id: rooms.len(),
            x,
            y,
            w,
            h,
        };
        for yy in y..y + h {
            for xx in x..x + w {
                map.set(xx, yy, FLOOR);
            }
        }
        rooms.push(room);
    }
    let (tree, rest) = mst_edges(&rooms);
    let mut corridors = Vec::new();
    for (a, b) in tree {
        carve_corridor(
            &mut map,
            rooms[a].center(),
            rooms[b].center(),
            rng.below(2) == 0,
        );
        corridors.push(Corridor { a, b, kind: "mst" });
    }
    // Extra loops: only consider short-ish edges to avoid spaghetti.
    let limit = rest.len().min(rooms.len() * 2);
    for &(a, b) in rest.iter().take(limit) {
        if rng.f64() < p.loop_chance {
            carve_corridor(
                &mut map,
                rooms[a].center(),
                rooms[b].center(),
                rng.below(2) == 0,
            );
            corridors.push(Corridor { a, b, kind: "loop" });
        }
    }
    let doors = place_doors(&mut map, &rooms);
    let floor_total = map.data.iter().filter(|&&c| c != WALL).count();
    let connected = match rooms.first() {
        Some(r) => flood_count(&map, r.center()) == floor_total,
        None => false,
    };
    Dungeon {
        width: p.width,
        height: p.height,
        seed: p.seed,
        rooms,
        corridors,
        doors,
        connected,
        map,
    }
}

/// A corridor cell on a room's wall ring, flanked by walls on both perpendicular sides,
/// becomes a door.
fn place_doors(map: &mut Grid<char>, rooms: &[Room]) -> Vec<(usize, usize)> {
    let mut doors = Vec::new();
    for r in rooms {
        let (x0, y0, x1, y1) = (r.x - 1, r.y - 1, r.x + r.w, r.y + r.h);
        let mut ring = Vec::new();
        for x in r.x..r.x + r.w {
            ring.push((x, y0, true));
            ring.push((x, y1, true));
        }
        for y in r.y..r.y + r.h {
            ring.push((x0, y, false));
            ring.push((x1, y, false));
        }
        for (x, y, horizontal_wall) in ring {
            if *map.get(x, y) != CORRIDOR {
                continue;
            }
            let flanked = if horizontal_wall {
                *map.get(x - 1, y) == WALL && *map.get(x + 1, y) == WALL
            } else {
                *map.get(x, y - 1) == WALL && *map.get(x, y + 1) == WALL
            };
            if flanked {
                map.set(x, y, DOOR);
                doors.push((x, y));
            }
        }
    }
    doors.sort_unstable();
    doors.dedup();
    doors
}

/// Render the map with corridors drawn as floor.
pub fn render(d: &Dungeon) -> String {
    let mut g = d.map.clone();
    for c in g.data.iter_mut() {
        if *c == CORRIDOR {
            *c = FLOOR;
        }
    }
    crate::common::render_ascii(&g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_connected() {
        for seed in 0..20 {
            let p = DungeonParams {
                seed,
                ..Default::default()
            };
            let a = generate(&p);
            let b = generate(&p);
            assert_eq!(render(&a), render(&b));
            assert!(a.connected, "seed {seed} not connected");
            assert!(a.rooms.len() >= 4);
        }
    }

    #[test]
    fn rooms_do_not_overlap() {
        let d = generate(&DungeonParams {
            seed: 5,
            ..Default::default()
        });
        for a in &d.rooms {
            for b in &d.rooms {
                if a.id < b.id {
                    let sep =
                        a.x + a.w < b.x || b.x + b.w < a.x || a.y + a.h < b.y || b.y + b.h < a.y;
                    assert!(sep, "rooms {} and {} overlap", a.id, b.id);
                }
            }
        }
    }

    #[test]
    fn mst_has_n_minus_one_edges() {
        let rooms: Vec<Room> = (0..6)
            .map(|i| Room {
                id: i,
                x: i * 7,
                y: (i * 3) % 5,
                w: 3,
                h: 3,
            })
            .collect();
        let (tree, rest) = mst_edges(&rooms);
        assert_eq!(tree.len(), 5);
        assert_eq!(rest.len(), 15 - 5);
    }
}
