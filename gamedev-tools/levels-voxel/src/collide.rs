//! `lvx-collide`: tile collision → merged collision geometry.
//!
//! * Solid tiles → greedy rectangle merge (maximal horizontal run, then grown downward).
//! * Solid tiles → closed contour polygons by marching-squares boundary tracing on the
//!   corner lattice (outer loops clockwise in y-down space, holes counter-clockwise),
//!   with collinear vertices removed. Saddle corners turn right, so diagonal-only contacts
//!   stay separate loops.
//! * Slope tiles (`/` rising right, `\` rising left) → one-sided surface segments merged
//!   along diagonal runs; one-way platform tiles (`=`) → merged horizontal segments tagged
//!   `one_way`.
//!
//! Checks (exit 1): unsupported slopes (no solid below), blocked one-way platforms (solid
//! directly above), shape budget overflow, and internal area mismatches.

use serde::Serialize;

use crate::common::{error_count, Grid, Issue};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Empty,
    Solid,
    SlopeR,
    SlopeL,
    OneWay,
}

/// Cell values → classes.
#[derive(Debug, Clone, Default)]
pub struct ClassMap {
    pub solid: Vec<u32>,
    pub slope_r: Vec<u32>,
    pub slope_l: Vec<u32>,
    pub one_way: Vec<u32>,
}

impl ClassMap {
    /// The legend used for ASCII inputs: `#`=1 solid, `/`=2, `\`=3, `=`=4.
    pub fn ascii() -> (Vec<(char, u32)>, ClassMap) {
        (
            vec![('.', 0), (' ', 0), ('#', 1), ('/', 2), ('\\', 3), ('=', 4)],
            ClassMap {
                solid: vec![1],
                slope_r: vec![2],
                slope_l: vec![3],
                one_way: vec![4],
            },
        )
    }
    pub fn classify(&self, v: u32) -> Class {
        if self.solid.contains(&v) {
            Class::Solid
        } else if self.slope_r.contains(&v) {
            Class::SlopeR
        } else if self.slope_l.contains(&v) {
            Class::SlopeL
        } else if self.one_way.contains(&v) {
            Class::OneWay
        } else {
            Class::Empty
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Polygon {
    pub outer: bool,
    pub area: i64,
    pub points: Vec<[i64; 2]>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Segment {
    pub kind: &'static str,
    pub a: [i64; 2],
    pub b: [i64; 2],
    pub normal: [f64; 2],
}

#[derive(Debug, Serialize, Default)]
pub struct Stats {
    pub solid_cells: usize,
    pub naive_boxes: usize,
    pub merged_rects: usize,
    pub polygons: usize,
    pub polygon_vertices: usize,
    pub segments: usize,
}

#[derive(Debug, Serialize)]
pub struct Collision {
    pub ok: bool,
    pub tile_size: u32,
    pub stats: Stats,
    pub issues: Vec<Issue>,
    /// `[x, y, w, h]` in tile units.
    pub rects: Vec<[usize; 4]>,
    pub polygons: Vec<Polygon>,
    pub segments: Vec<Segment>,
}

/// Greedy rectangle merge over a solid mask.
pub fn merge_rects(solid: &[bool], w: usize, h: usize) -> Vec<[usize; 4]> {
    let mut used = vec![false; w * h];
    let mut out = Vec::new();
    for y in 0..h {
        let mut x = 0;
        while x < w {
            let i = y * w + x;
            if !solid[i] || used[i] {
                x += 1;
                continue;
            }
            let mut rw = 1;
            while x + rw < w && solid[i + rw] && !used[i + rw] {
                rw += 1;
            }
            let mut rh = 1;
            'grow: while y + rh < h {
                let row = (y + rh) * w + x;
                for k in row..row + rw {
                    if !solid[k] || used[k] {
                        break 'grow;
                    }
                }
                rh += 1;
            }
            for yy in y..y + rh {
                used[yy * w + x..yy * w + x + rw]
                    .iter_mut()
                    .for_each(|u| *u = true);
            }
            out.push([x, y, rw, rh]);
            x += rw;
        }
    }
    out
}

// Directions: 0 = +x, 1 = +y (down), 2 = -x, 3 = -y.
const DX: [i64; 4] = [1, 0, -1, 0];
const DY: [i64; 4] = [0, 1, 0, -1];

/// Marching-squares contour tracing of the solid mask (tile units).
pub fn trace_contours(solid: &[bool], w: usize, h: usize) -> Vec<Polygon> {
    let cw = w + 1;
    let s = |x: i64, y: i64| {
        x >= 0
            && y >= 0
            && (x as usize) < w
            && (y as usize) < h
            && solid[y as usize * w + x as usize]
    };
    // Per corner: bitset of outgoing boundary directions, from the marching-squares case of
    // the 2×2 cells around it (TL=1, TR=2, BL=4, BR=8). Walking keeps solid on the right.
    let mut out_dirs = vec![0u8; cw * (h + 1)];
    for cy in 0..=h as i64 {
        for cx in 0..=w as i64 {
            let case = s(cx - 1, cy - 1) as u8
                | (s(cx, cy - 1) as u8) << 1
                | (s(cx - 1, cy) as u8) << 2
                | (s(cx, cy) as u8) << 3;
            let (tl, tr, bl, br) = (case & 1 != 0, case & 2 != 0, case & 4 != 0, case & 8 != 0);
            let mut d = 0u8;
            if br && !tr {
                d |= 1 << 0; // top edge of BR cell, heading +x
            }
            if bl && !br {
                d |= 1 << 1; // right edge of BL cell, heading +y
            }
            if tl && !bl {
                d |= 1 << 2; // bottom edge of TL cell, heading -x
            }
            if tr && !tl {
                d |= 1 << 3; // left edge of TR cell, heading -y
            }
            out_dirs[cy as usize * cw + cx as usize] = d;
        }
    }
    let mut polys = Vec::new();
    let mut pts: Vec<[i64; 2]> = Vec::new();
    for start in 0..out_dirs.len() {
        while out_dirs[start] != 0 {
            let mut dir = out_dirs[start].trailing_zeros() as usize;
            let (sx, sy) = ((start % cw) as i64, (start / cw) as i64);
            let (mut x, mut y) = (sx, sy);
            pts.clear();
            loop {
                let ci = y as usize * cw + x as usize;
                out_dirs[ci] &= !(1 << dir);
                pts.push([x, y]);
                x += DX[dir];
                y += DY[dir];
                if x == sx && y == sy {
                    break;
                }
                let avail = out_dirs[y as usize * cw + x as usize];
                // Prefer right turn, then straight, then left (saddles stay separated).
                dir = [(dir + 1) % 4, dir, (dir + 3) % 4]
                    .into_iter()
                    .find(|&d| avail & (1 << d) != 0)
                    .unwrap_or(dir);
            }
            // Drop collinear vertices.
            let n = pts.len();
            let mut simple = Vec::with_capacity(n);
            for i in 0..n {
                let p = pts[(i + n - 1) % n];
                let c = pts[i];
                let q = pts[(i + 1) % n];
                if (c[0] - p[0]) * (q[1] - c[1]) - (c[1] - p[1]) * (q[0] - c[0]) != 0 {
                    simple.push(c);
                }
            }
            let mut area2 = 0i64;
            for i in 0..simple.len() {
                let (a, b) = (simple[i], simple[(i + 1) % simple.len()]);
                area2 += a[0] * b[1] - b[0] * a[1];
            }
            polys.push(Polygon {
                outer: area2 > 0,
                area: area2 / 2,
                points: simple,
            });
        }
    }
    polys
}

/// Full collision build + checks.
pub fn build(
    grid: &Grid,
    classes: &ClassMap,
    tile_size: u32,
    max_shapes: Option<usize>,
) -> Collision {
    let (w, h) = (grid.width, grid.height);
    let cls: Vec<Class> = grid.cells.iter().map(|&v| classes.classify(v)).collect();
    let at = |x: i64, y: i64| {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
            Class::Empty
        } else {
            cls[y as usize * w + x as usize]
        }
    };
    let solid: Vec<bool> = cls.iter().map(|&c| c == Class::Solid).collect();
    let mut issues = Vec::new();
    let mut st = Stats {
        solid_cells: solid.iter().filter(|&&s| s).count(),
        ..Default::default()
    };
    st.naive_boxes = st.solid_cells;
    let rects = merge_rects(&solid, w, h);
    let polygons = trace_contours(&solid, w, h);
    let rect_area: usize = rects.iter().map(|r| r[2] * r[3]).sum();
    let poly_area: i64 = polygons.iter().map(|p| p.area).sum();
    if rect_area != st.solid_cells || poly_area != st.solid_cells as i64 {
        issues.push(Issue::error(
            "area-mismatch",
            format!(
                "solid {} vs rects {rect_area} vs contours {poly_area}",
                st.solid_cells
            ),
        ));
    }
    let t = tile_size as i64;
    let mut segments = Vec::new();
    let r2 = std::f64::consts::FRAC_1_SQRT_2;
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let c = at(x, y);
            match c {
                Class::SlopeR | Class::SlopeL => {
                    let below = at(x, y + 1);
                    if y + 1 < h as i64 && below != Class::Solid {
                        issues.push(Issue::error(
                            "slope-unsupported",
                            format!("slope at ({x}, {y}) has no solid tile below"),
                        ));
                    }
                    // Run start: the previous tile along the diagonal is not the same slope.
                    let (px, nx, normal) = if c == Class::SlopeR {
                        (-1, 1, [-r2, -r2])
                    } else {
                        (1, -1, [r2, -r2])
                    };
                    if at(x + px, y + 1) == c {
                        continue;
                    }
                    let mut n = 1;
                    while at(x + nx * n, y - n) == c {
                        n += 1;
                    }
                    let (a, b) = if c == Class::SlopeR {
                        ([x * t, (y + 1) * t], [(x + n) * t, (y + 1 - n) * t])
                    } else {
                        (
                            [(x + 1 - n) * t, (y + 1 - n) * t],
                            [(x + 1) * t, (y + 1) * t],
                        )
                    };
                    segments.push(Segment {
                        kind: "slope",
                        a,
                        b,
                        normal,
                    });
                }
                Class::OneWay => {
                    if at(x, y - 1) == Class::Solid {
                        issues.push(Issue::error(
                            "oneway-blocked",
                            format!("one-way platform at ({x}, {y}) has solid directly above"),
                        ));
                    }
                    if at(x - 1, y) == Class::OneWay {
                        continue;
                    }
                    let mut n = 1;
                    while at(x + n, y) == Class::OneWay {
                        n += 1;
                    }
                    segments.push(Segment {
                        kind: "one_way",
                        a: [x * t, y * t],
                        b: [(x + n) * t, y * t],
                        normal: [0.0, -1.0],
                    });
                }
                _ => {}
            }
        }
    }
    st.merged_rects = rects.len();
    st.polygons = polygons.len();
    st.polygon_vertices = polygons.iter().map(|p| p.points.len()).sum();
    st.segments = segments.len();
    if let Some(m) = max_shapes {
        if rects.len() + segments.len() > m {
            issues.push(Issue::error(
                "shape-budget",
                format!(
                    "{} rects + {} segments exceed the budget of {m}",
                    rects.len(),
                    segments.len()
                ),
            ));
        }
    }
    let ok = error_count(&issues) == 0;
    Collision {
        ok,
        tile_size,
        stats: st,
        issues,
        rects,
        polygons,
        segments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(s: &str) -> Grid {
        Grid::from_ascii(s, &ClassMap::ascii().0).unwrap()
    }

    #[test]
    fn rects_and_contours_with_hole() {
        let g = grid("#####\n#...#\n#####\n");
        let c = build(&g, &ClassMap::ascii().1, 16, None);
        assert!(c.ok, "{:?}", c.issues);
        assert_eq!(c.stats.solid_cells, 12);
        assert_eq!(c.rects.len(), 4); // top row, two side columns, bottom middle
        assert_eq!(c.polygons.len(), 2);
        let outer = c.polygons.iter().find(|p| p.outer).unwrap();
        assert_eq!(outer.points.len(), 4);
        assert_eq!(outer.area, 15);
        let hole = c.polygons.iter().find(|p| !p.outer).unwrap();
        assert_eq!(hole.area, -3);
    }

    #[test]
    fn diagonal_contacts_slopes_and_oneway() {
        let g = grid("#.\n.#\n");
        let c = build(&g, &ClassMap::ascii().1, 1, None);
        assert_eq!(c.polygons.len(), 2);
        let g = grid("....\n../#\n./##\n####\n");
        let c = build(&g, &ClassMap::ascii().1, 8, None);
        assert!(c.ok, "{:?}", c.issues);
        assert_eq!(c.segments.len(), 1);
        assert_eq!(c.segments[0].a, [8, 24]);
        assert_eq!(c.segments[0].b, [24, 8]);
        let g = grid("/...\n.==.\n.#..\n");
        let c = build(&g, &ClassMap::ascii().1, 8, None);
        assert!(!c.ok);
        assert!(c.issues.iter().any(|i| i.code == "slope-unsupported"));
        let g = grid(".#..\n.==.\n");
        let c = build(&g, &ClassMap::ascii().1, 8, None);
        assert!(c.issues.iter().any(|i| i.code == "oneway-blocked"));
    }
}
