//! `gfx-sprite-pack`: packs sprites into an atlas with the MaxRects
//! algorithm (best-short-side-fit), with alpha trimming, padding, edge
//! extrusion and duplicate aliasing; also slices grid sprite sheets.

use crate::common::{GfxError, ImageF, Result};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x
            && o.y >= self.y
            && o.x + o.w <= self.x + self.w
            && o.y + o.h <= self.y + self.h
    }
    fn intersects(&self, o: &Rect) -> bool {
        o.x < self.x + self.w && o.x + o.w > self.x && o.y < self.y + self.h && o.y + o.h > self.y
    }
}

/// MaxRects bin with best-short-side-fit placement.
pub struct MaxRects {
    free: Vec<Rect>,
    scratch: Vec<Rect>,
}

impl MaxRects {
    pub fn new(w: u32, h: u32) -> Self {
        MaxRects {
            free: vec![Rect { x: 0, y: 0, w, h }],
            scratch: Vec::new(),
        }
    }

    pub fn insert(&mut self, w: u32, h: u32) -> Option<Rect> {
        let mut best: Option<(u32, u32, Rect)> = None;
        for f in &self.free {
            if f.w >= w && f.h >= h {
                let short = (f.w - w).min(f.h - h);
                let long = (f.w - w).max(f.h - h);
                if best.is_none_or(|(s, l, _)| (short, long) < (s, l)) {
                    best = Some((
                        short,
                        long,
                        Rect {
                            x: f.x,
                            y: f.y,
                            w,
                            h,
                        },
                    ));
                }
            }
        }
        let (_, _, placed) = best?;
        self.split(&placed);
        Some(placed)
    }

    fn split(&mut self, used: &Rect) {
        self.scratch.clear();
        // Indices (into scratch) of rectangles created by this split; the
        // rest are untouched free rectangles carried over.
        let mut fresh: Vec<usize> = Vec::new();
        for f in &self.free {
            if !f.intersects(used) {
                self.scratch.push(*f);
                continue;
            }
            if used.x > f.x {
                fresh.push(self.scratch.len());
                self.scratch.push(Rect {
                    w: used.x - f.x,
                    ..*f
                });
            }
            if used.x + used.w < f.x + f.w {
                let nx = used.x + used.w;
                fresh.push(self.scratch.len());
                self.scratch.push(Rect {
                    x: nx,
                    w: f.x + f.w - nx,
                    ..*f
                });
            }
            if used.y > f.y {
                fresh.push(self.scratch.len());
                self.scratch.push(Rect {
                    h: used.y - f.y,
                    ..*f
                });
            }
            if used.y + used.h < f.y + f.h {
                let ny = used.y + used.h;
                fresh.push(self.scratch.len());
                self.scratch.push(Rect {
                    y: ny,
                    h: f.y + f.h - ny,
                    ..*f
                });
            }
        }
        // Prune rectangles contained in others (an exact duplicate keeps its
        // first copy). The carried-over rectangles came out of the previous
        // prune, so none of them contains (or duplicates) another: a carried
        // rectangle can only be dominated by a fresh one, while a fresh one
        // is checked against everything. Same result as the all-pairs test.
        self.free.clear();
        let n = self.scratch.len();
        let mut is_fresh = vec![false; n];
        for &i in &fresh {
            is_fresh[i] = true;
        }
        let dominates = |j: usize, i: usize| {
            let (a, b) = (self.scratch[i], self.scratch[j]);
            j != i && b.contains(&a) && (a != b || j < i)
        };
        for (i, &fresh_i) in is_fresh.iter().enumerate() {
            let dominated = if fresh_i {
                (0..n).any(|j| dominates(j, i))
            } else {
                fresh.iter().any(|&j| dominates(j, i))
            };
            if !dominated {
                self.free.push(self.scratch[i]);
            }
        }
    }
}

/// Bounding box of texels with alpha above `threshold`; `None` if empty.
pub fn trim_rect(img: &ImageF, threshold: f32) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..img.height {
        for x in 0..img.width {
            if img.get(x, y)[3] > threshold {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    (x0 != u32::MAX).then(|| Rect {
        x: x0,
        y: y0,
        w: x1 - x0 + 1,
        h: y1 - y0 + 1,
    })
}

#[derive(Debug, Serialize, Clone)]
pub struct Size {
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub name: String,
    pub frame: Rect,
    pub trimmed: bool,
    pub sprite_source_size: Rect,
    pub source_size: Size,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias_of: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Atlas {
    pub size: Size,
    pub occupancy: f64,
    pub frames: Vec<Frame>,
    #[serde(skip)]
    pub image: ImageF,
}

#[derive(Debug, Clone)]
pub struct PackOptions {
    pub padding: u32,
    pub extrude: u32,
    pub trim: bool,
    pub max_size: u32,
    pub pot: bool,
    pub alpha_threshold: f32,
}

fn pixel_key(img: &ImageF, r: &Rect) -> Vec<u8> {
    let mut v = Vec::with_capacity((r.w * r.h * 4 + 8) as usize);
    v.extend(r.w.to_le_bytes());
    v.extend(r.h.to_le_bytes());
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            v.extend(img.get(x, y).map(crate::common::to_u8));
        }
    }
    v
}

/// Pack named sprites. Returns `Ok(None)` if they do not fit in `max_size`.
pub fn pack(sprites: &[(String, ImageF)], opt: &PackOptions) -> Result<Option<Atlas>> {
    if opt.extrude > opt.padding {
        return Err(GfxError::invalid("extrude must not exceed padding"));
    }
    struct Item {
        idx: usize,
        src: Rect,
        alias: Option<usize>,
    }
    let mut items = Vec::with_capacity(sprites.len());
    let mut seen: HashMap<Vec<u8>, usize> = HashMap::new();
    for (idx, (_, img)) in sprites.iter().enumerate() {
        let full = Rect {
            x: 0,
            y: 0,
            w: img.width,
            h: img.height,
        };
        let src = if opt.trim {
            trim_rect(img, opt.alpha_threshold).unwrap_or(Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            })
        } else {
            full
        };
        let key = pixel_key(img, &src);
        let alias = seen.get(&key).copied();
        if alias.is_none() {
            seen.insert(key, idx);
        }
        items.push(Item { idx, src, alias });
    }
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&i| items[i].alias.is_none())
        .collect();
    order.sort_by(|&a, &b| {
        let (ra, rb) = (items[a].src, items[b].src);
        (rb.w.max(rb.h), rb.w * rb.h)
            .cmp(&(ra.w.max(ra.h), ra.w * ra.h))
            .then_with(|| sprites[a].0.cmp(&sprites[b].0))
    });
    let p = opt.padding;
    let area: u64 = order
        .iter()
        .map(|&i| (items[i].src.w + p) as u64 * (items[i].src.h + p) as u64)
        .sum();
    // Candidate power-of-two sizes ordered by area, then squareness.
    let mut cands = Vec::new();
    let mut w = 16;
    while w <= opt.max_size {
        let mut h = 16;
        while h <= opt.max_size {
            if (w as u64) * (h as u64) >= area {
                cands.push((w, h));
            }
            h *= 2;
        }
        w *= 2;
    }
    cands.sort_by_key(|&(w, h)| (w as u64 * h as u64, w.abs_diff(h), std::cmp::Reverse(w)));
    let mut placed = vec![Rect::default(); sprites.len()];
    for (bw, bh) in cands {
        if bw <= p || bh <= p {
            continue;
        }
        let mut bin = MaxRects::new(bw - p, bh - p);
        let ok = order.iter().all(
            |&i| match bin.insert(items[i].src.w + p, items[i].src.h + p) {
                Some(r) => {
                    placed[i] = Rect {
                        x: r.x + p,
                        y: r.y + p,
                        w: items[i].src.w,
                        h: items[i].src.h,
                    };
                    true
                }
                None => false,
            },
        );
        if !ok {
            continue;
        }
        let used_h = order
            .iter()
            .map(|&i| placed[i].y + placed[i].h + p)
            .max()
            .unwrap_or(1);
        let used_w = order
            .iter()
            .map(|&i| placed[i].x + placed[i].w + p)
            .max()
            .unwrap_or(1);
        let (aw, ah) = if opt.pot {
            (bw, bh)
        } else {
            (used_w.min(bw), used_h.min(bh))
        };
        let mut image = ImageF::new(aw, ah);
        let mut frames = Vec::with_capacity(items.len());
        let mut used_area = 0u64;
        for it in &items {
            let (name, img) = &sprites[it.idx];
            let dst = placed[it.alias.unwrap_or(it.idx)];
            if it.alias.is_none() {
                used_area += dst.w as u64 * dst.h as u64;
                let e = opt.extrude as i64;
                for dy in -e..dst.h as i64 + e {
                    for dx in -e..dst.w as i64 + e {
                        let sx = it.src.x + dx.clamp(0, dst.w as i64 - 1) as u32;
                        let sy = it.src.y + dy.clamp(0, dst.h as i64 - 1) as u32;
                        let tx = (dst.x as i64 + dx) as u32;
                        let ty = (dst.y as i64 + dy) as u32;
                        image.set(tx, ty, img.get(sx, sy));
                    }
                }
            }
            frames.push(Frame {
                name: name.clone(),
                frame: dst,
                trimmed: it.src.w != img.width || it.src.h != img.height,
                sprite_source_size: it.src,
                source_size: Size {
                    w: img.width,
                    h: img.height,
                },
                alias_of: it.alias.map(|a| sprites[a].0.clone()),
            });
        }
        frames.sort_by(|a, b| a.name.cmp(&b.name));
        return Ok(Some(Atlas {
            size: Size { w: aw, h: ah },
            occupancy: used_area as f64 / (aw as f64 * ah as f64),
            frames,
            image,
        }));
    }
    Ok(None)
}

#[derive(Debug, Clone)]
pub struct Grid {
    pub cell_w: u32,
    pub cell_h: u32,
    pub margin: u32,
    pub spacing: u32,
}

#[derive(Debug, Serialize)]
pub struct SliceResult {
    pub columns: u32,
    pub rows: u32,
    pub leftover: Size,
    pub frames: Vec<Frame>,
    pub empty_cells: u32,
}

/// Slice a grid sheet into frames (empty cells skipped unless `keep_empty`).
pub fn slice(sheet: &ImageF, g: &Grid, prefix: &str, keep_empty: bool) -> Result<SliceResult> {
    if g.cell_w == 0 || g.cell_h == 0 {
        return Err(GfxError::invalid("cell size must be > 0"));
    }
    let fit = |total: u32, cell: u32| -> u32 {
        let avail = total.saturating_sub(2 * g.margin) + g.spacing;
        avail / (cell + g.spacing)
    };
    let cols = fit(sheet.width, g.cell_w);
    let rows = fit(sheet.height, g.cell_h);
    let used = |n: u32, cell: u32| 2 * g.margin + n * cell + n.saturating_sub(1) * g.spacing;
    let leftover = Size {
        w: sheet.width.saturating_sub(used(cols, g.cell_w)),
        h: sheet.height.saturating_sub(used(rows, g.cell_h)),
    };
    let mut frames = Vec::new();
    let mut empty = 0;
    for r in 0..rows {
        for c in 0..cols {
            let cell = Rect {
                x: g.margin + c * (g.cell_w + g.spacing),
                y: g.margin + r * (g.cell_h + g.spacing),
                w: g.cell_w,
                h: g.cell_h,
            };
            let mut trim: Option<Rect> = None;
            for y in cell.y..cell.y + cell.h {
                for x in cell.x..cell.x + cell.w {
                    if sheet.get(x, y)[3] > 0.0 {
                        let t = trim.get_or_insert(Rect { x, y, w: 1, h: 1 });
                        let (x0, y0) = (t.x.min(x), t.y.min(y));
                        let (x1, y1) = ((t.x + t.w).max(x + 1), (t.y + t.h).max(y + 1));
                        *t = Rect {
                            x: x0,
                            y: y0,
                            w: x1 - x0,
                            h: y1 - y0,
                        };
                    }
                }
            }
            if trim.is_none() {
                empty += 1;
                if !keep_empty {
                    continue;
                }
            }
            let t = trim.unwrap_or(cell);
            frames.push(Frame {
                name: format!("{prefix}_{:03}", r * cols + c),
                frame: cell,
                trimmed: t != cell,
                sprite_source_size: Rect {
                    x: t.x - cell.x,
                    y: t.y - cell.y,
                    w: t.w,
                    h: t.h,
                },
                source_size: Size {
                    w: g.cell_w,
                    h: g.cell_h,
                },
                alias_of: None,
            });
        }
    }
    Ok(SliceResult {
        columns: cols,
        rows,
        leftover,
        frames,
        empty_cells: empty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sprite(w: u32, h: u32, border: u32, color: f32) -> ImageF {
        let mut img = ImageF::new(w, h);
        for y in border..h - border {
            for x in border..w - border {
                img.set(x, y, [color, 0.0, 0.0, 1.0]);
            }
        }
        img
    }

    #[test]
    fn maxrects_no_overlap() {
        let mut bin = MaxRects::new(64, 64);
        let mut rs = Vec::new();
        for (w, h) in [(32, 32), (8, 40), (32, 16), (16, 16), (16, 16), (24, 8)] {
            rs.push(bin.insert(w, h).expect("fits"));
        }
        for i in 0..rs.len() {
            assert!(rs[i].x + rs[i].w <= 64 && rs[i].y + rs[i].h <= 64);
            for j in i + 1..rs.len() {
                assert!(!rs[i].intersects(&rs[j]), "{:?} {:?}", rs[i], rs[j]);
            }
        }
        assert!(bin.insert(64, 64).is_none());
    }

    /// The original split with the all-pairs prune, kept as the reference.
    fn split_reference(free: &[Rect], used: &Rect) -> Vec<Rect> {
        let mut scratch = Vec::new();
        for f in free {
            if !f.intersects(used) {
                scratch.push(*f);
                continue;
            }
            if used.x > f.x {
                scratch.push(Rect {
                    w: used.x - f.x,
                    ..*f
                });
            }
            if used.x + used.w < f.x + f.w {
                let nx = used.x + used.w;
                scratch.push(Rect {
                    x: nx,
                    w: f.x + f.w - nx,
                    ..*f
                });
            }
            if used.y > f.y {
                scratch.push(Rect {
                    h: used.y - f.y,
                    ..*f
                });
            }
            if used.y + used.h < f.y + f.h {
                let ny = used.y + used.h;
                scratch.push(Rect {
                    y: ny,
                    h: f.y + f.h - ny,
                    ..*f
                });
            }
        }
        let n = scratch.len();
        (0..n)
            .filter(|&i| {
                let a = scratch[i];
                !(0..n).any(|j| {
                    let b = scratch[j];
                    j != i && b.contains(&a) && (a != b || j < i)
                })
            })
            .map(|i| scratch[i])
            .collect()
    }

    #[test]
    fn incremental_prune_matches_all_pairs() {
        let mut rng = crate::common::Rng::new(21);
        for _ in 0..20 {
            let mut bin = MaxRects::new(256, 256);
            for _ in 0..200 {
                let (w, h) = (1 + rng.below(40) as u32, 1 + rng.below(40) as u32);
                let before = bin.free.clone();
                let Some(r) = bin.insert(w, h) else { break };
                assert_eq!(bin.free, split_reference(&before, &r));
            }
        }
    }

    #[test]
    fn pack_trims_aliases_and_fails_when_too_big() {
        let sprites = vec![
            ("a".to_string(), sprite(20, 20, 2, 1.0)),
            ("b".to_string(), sprite(12, 30, 1, 0.5)),
            ("c".to_string(), sprite(20, 20, 2, 1.0)),
        ];
        let opt = PackOptions {
            padding: 2,
            extrude: 1,
            trim: true,
            max_size: 256,
            pot: false,
            alpha_threshold: 0.0,
        };
        let atlas = pack(&sprites, &opt).unwrap().unwrap();
        let a = &atlas.frames[0];
        assert!(a.trimmed);
        assert_eq!((a.frame.w, a.frame.h), (16, 16));
        assert_eq!(atlas.frames[2].alias_of.as_deref(), Some("a"));
        assert_eq!(atlas.image.get(a.frame.x, a.frame.y)[3], 1.0);
        let small = PackOptions {
            max_size: 16,
            ..opt
        };
        assert!(pack(&sprites, &small).unwrap().is_none());
    }

    #[test]
    fn slice_grid_skips_empty() {
        let mut sheet = ImageF::new(34, 16);
        // margin 1, spacing 0, cells 8x8: 4 cols, 1 row (8 leftover px high minus margins)
        sheet.set(3, 3, [1.0; 4]);
        sheet.set(12, 2, [1.0; 4]);
        let g = Grid {
            cell_w: 8,
            cell_h: 8,
            margin: 1,
            spacing: 0,
        };
        let r = slice(&sheet, &g, "s", false).unwrap();
        assert_eq!((r.columns, r.rows), (4, 1));
        assert_eq!(r.frames.len(), 2);
        assert_eq!(r.empty_cells, 2);
        assert_eq!(r.leftover.h, 6);
        assert_eq!(
            r.frames[0].sprite_source_size,
            Rect {
                x: 2,
                y: 2,
                w: 1,
                h: 1
            }
        );
    }
}
