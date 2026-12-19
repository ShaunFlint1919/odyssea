//! Navigation baking: clearance (distance-to-obstacle) maps, per-radius walkability,
//! island detection and a sector-based region graph with portals.

use crate::common::Grid;
use serde::Serialize;
use std::collections::VecDeque;

/// Chebyshev distance (in tiles) from each cell to the nearest blocked cell or map edge.
/// Blocked cells get 0; an open cell touching a wall gets 1.
pub fn clearance(grid: &Grid) -> Vec<u16> {
    let (w, h) = (grid.width, grid.height);
    let mut d = vec![0u16; w * h];
    let mut q = VecDeque::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if grid.cost[i] == 0 {
                continue;
            }
            // Seeds: open cells adjacent (8-way) to a blocked cell or the border.
            let mut edge = false;
            for dy in -1..=1i32 {
                for dx in -1..=1i32 {
                    if !grid.open(x as i32 + dx, y as i32 + dy) {
                        edge = true;
                    }
                }
            }
            if edge {
                d[i] = 1;
                q.push_back(i);
            }
        }
    }
    while let Some(i) = q.pop_front() {
        let (x, y) = grid.xy(i);
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if !grid.open(nx, ny) {
                    continue;
                }
                let ni = grid.idx(nx as usize, ny as usize);
                if d[ni] == 0 {
                    d[ni] = d[i] + 1;
                    q.push_back(ni);
                }
            }
        }
    }
    d
}

/// Minimum clearance needed for an agent of radius `r` (tiles) centred on a cell.
pub fn required_clearance(radius: f64) -> u16 {
    // Distance from the cell centre to the nearest blocked edge is (d - 0.5).
    (radius + 0.5).ceil().max(1.0) as u16
}

/// Connected-component labelling of cells with `clear >= need`. Returns (labels, sizes).
/// Label `u32::MAX` marks non-walkable cells.
pub fn islands(grid: &Grid, clear: &[u16], need: u16, eight: bool) -> (Vec<u32>, Vec<usize>) {
    let n = grid.width * grid.height;
    let mut label = vec![u32::MAX; n];
    let mut sizes = Vec::new();
    let mut stack = Vec::with_capacity(64);
    let ok =
        |x: i32, y: i32| grid.in_bounds(x, y) && clear[grid.idx(x as usize, y as usize)] >= need;
    for s in 0..n {
        if label[s] != u32::MAX || clear[s] < need {
            continue;
        }
        let id = sizes.len() as u32;
        let mut size = 0;
        label[s] = id;
        stack.push(s);
        while let Some(i) = stack.pop() {
            size += 1;
            let (x, y) = grid.xy(i);
            let (xi, yi) = (x as i32, y as i32);
            let dirs = if eight { 8 } else { 4 };
            for &(dx, dy) in &crate::common::DIRS8[..dirs] {
                let (nx, ny) = (xi + dx, yi + dy);
                if !ok(nx, ny) || (dx != 0 && dy != 0 && !(ok(xi + dx, yi) && ok(xi, yi + dy))) {
                    continue;
                }
                let ni = grid.idx(nx as usize, ny as usize);
                if label[ni] == u32::MAX {
                    label[ni] = id;
                    stack.push(ni);
                }
            }
        }
        sizes.push(size);
    }
    (label, sizes)
}

#[derive(Debug, Serialize, Clone)]
pub struct Region {
    pub id: usize,
    pub sector: (usize, usize),
    pub cells: usize,
    pub centroid: (f64, f64),
    pub island: u32,
}

#[derive(Debug, Serialize, Clone)]
pub struct Portal {
    pub a: usize,
    pub b: usize,
    /// First and last cell of the run on side `a`.
    pub from: (usize, usize),
    pub to: (usize, usize),
    pub width: usize,
}

#[derive(Debug, Serialize)]
pub struct RegionGraph {
    pub sector_size: usize,
    pub regions: Vec<Region>,
    pub portals: Vec<Portal>,
}

/// Splits the map into `sector`-sized squares, labels 4-connected regions inside each sector
/// and connects regions across sector borders with portals (maximal runs of open pairs).
pub fn region_graph(
    grid: &Grid,
    clear: &[u16],
    need: u16,
    sector: usize,
    island: &[u32],
) -> RegionGraph {
    let (w, h) = (grid.width, grid.height);
    let sector = sector.max(1);
    let ok = |i: usize| clear[i] >= need;
    let mut rid = vec![usize::MAX; w * h];
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    for i in 0..w * h {
        if !ok(i) || rid[i] != usize::MAX {
            continue;
        }
        let (sx, sy) = grid.xy(i);
        let sec = (sx / sector, sy / sector);
        let id = regions.len();
        let (mut cnt, mut cx, mut cy) = (0usize, 0f64, 0f64);
        rid[i] = id;
        stack.push(i);
        while let Some(c) = stack.pop() {
            let (x, y) = grid.xy(c);
            cnt += 1;
            cx += x as f64;
            cy += y as f64;
            for &(dx, dy) in &crate::common::DIRS8[..4] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if !grid.in_bounds(nx, ny) {
                    continue;
                }
                let (nx, ny) = (nx as usize, ny as usize);
                let ni = grid.idx(nx, ny);
                if ok(ni) && rid[ni] == usize::MAX && (nx / sector, ny / sector) == sec {
                    rid[ni] = id;
                    stack.push(ni);
                }
            }
        }
        regions.push(Region {
            id,
            sector: sec,
            cells: cnt,
            centroid: (cx / cnt as f64, cy / cnt as f64),
            island: island[i],
        });
    }
    let mut portals = Vec::new();
    // Vertical borders (between x = k*sector - 1 and k*sector), scanning down.
    let flush = |run: &mut Option<Portal>, portals: &mut Vec<Portal>| {
        if let Some(p) = run.take() {
            portals.push(p);
        }
    };
    let mut bx = sector;
    while bx < w {
        let mut run: Option<Portal> = None;
        for y in 0..h {
            let (l, r) = (grid.idx(bx - 1, y), grid.idx(bx, y));
            if ok(l) && ok(r) {
                let (a, b) = (rid[l], rid[r]);
                match &mut run {
                    Some(p) if p.a == a && p.b == b => {
                        p.to = (bx - 1, y);
                        p.width += 1;
                    }
                    _ => {
                        flush(&mut run, &mut portals);
                        run = Some(Portal {
                            a,
                            b,
                            from: (bx - 1, y),
                            to: (bx - 1, y),
                            width: 1,
                        });
                    }
                }
            } else {
                flush(&mut run, &mut portals);
            }
        }
        flush(&mut run, &mut portals);
        bx += sector;
    }
    let mut by = sector;
    while by < h {
        let mut run: Option<Portal> = None;
        for x in 0..w {
            let (u, d) = (grid.idx(x, by - 1), grid.idx(x, by));
            if ok(u) && ok(d) {
                let (a, b) = (rid[u], rid[d]);
                match &mut run {
                    Some(p) if p.a == a && p.b == b => {
                        p.to = (x, by - 1);
                        p.width += 1;
                    }
                    _ => {
                        flush(&mut run, &mut portals);
                        run = Some(Portal {
                            a,
                            b,
                            from: (x, by - 1),
                            to: (x, by - 1),
                            width: 1,
                        });
                    }
                }
            } else {
                flush(&mut run, &mut portals);
            }
        }
        flush(&mut run, &mut portals);
        by += sector;
    }
    RegionGraph {
        sector_size: sector,
        regions,
        portals,
    }
}

/// ASCII rendering of a clearance map (0-9, `+` for >= 10, `#` blocked).
pub fn render_clearance(grid: &Grid, clear: &[u16]) -> String {
    let mut s = String::with_capacity((grid.width + 1) * grid.height);
    for y in 0..grid.height {
        for x in 0..grid.width {
            let c = clear[grid.idx(x, y)];
            s.push(match c {
                0 => '#',
                1..=9 => (b'0' + c as u8) as char,
                _ => '+',
            });
        }
        s.push('\n');
    }
    s
}

/// ASCII rendering of island labels (`a`..`z`, then `*`), `#` for non-walkable.
pub fn render_islands(grid: &Grid, label: &[u32]) -> String {
    let mut s = String::with_capacity((grid.width + 1) * grid.height);
    for y in 0..grid.height {
        for x in 0..grid.width {
            let l = label[grid.idx(x, y)];
            s.push(match l {
                u32::MAX => '#',
                0..=25 => (b'a' + l as u8) as char,
                _ => '*',
            });
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearance_grows_away_from_walls() {
        let g = Grid::parse(".......\n.......\n.......\n.......\n.......\n").unwrap();
        let c = clearance(&g);
        assert_eq!(c[g.idx(0, 0)], 1);
        assert_eq!(c[g.idx(1, 1)], 2);
        assert_eq!(c[g.idx(3, 2)], 3);
        assert_eq!(required_clearance(0.4), 1);
        assert_eq!(required_clearance(1.0), 2);
    }

    #[test]
    fn narrow_gap_splits_islands_for_big_agents() {
        let g = Grid::parse(
            "..........\n..........\n..........\n#####.####\n..........\n..........\n..........\n",
        )
        .unwrap();
        let c = clearance(&g);
        let (_, small) = islands(&g, &c, required_clearance(0.4), true);
        assert_eq!(small.len(), 1);
        let (_, big) = islands(&g, &c, required_clearance(1.0), true);
        assert_eq!(big.len(), 2);
    }

    #[test]
    fn region_graph_links_sectors() {
        let g = Grid::parse("........\n........\n........\n........\n").unwrap();
        let c = clearance(&g);
        let (lab, _) = islands(&g, &c, 1, true);
        let rg = region_graph(&g, &c, 1, 4, &lab);
        assert_eq!(rg.regions.len(), 2);
        assert_eq!(rg.portals.len(), 1);
        assert_eq!(rg.portals[0].width, 4);
    }
}
