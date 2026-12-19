//! `retro-palette-fit`: check and fix "N colours per tile, K shared
//! sub-palettes" constraints.
//!
//! Every tile's colour set (minus an optional shared backdrop colour that is
//! present in every sub-palette) must be a subset of one of `K` sub-palettes,
//! each holding at most `C` colours (the backdrop takes one of the slots).
//! Assignment is a set-packing problem; we solve it with
//!
//! 1. **greedy**: unique colour sets sorted by size, each placed into the
//!    sub-palette that grows the least while staying within capacity;
//! 2. **refinement**: seeded local search with move and swap steps
//!    minimising `1000 * overflow + total colours` (plateau moves allowed).
//!
//! Violations are reported per tile. `fix` trims overflowing sub-palettes to
//! their most-used colours and remaps pixels to the nearest kept colour.

use crate::common::{color_dist, hex_color, norm, Img, Result, RetroError, Rgba, Rng};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone)]
pub struct Options {
    pub tile_w: usize,
    pub tile_h: usize,
    pub subpalettes: usize,
    pub colors_per_sub: usize,
    /// Shared colour present in every sub-palette (slot 0).
    pub backdrop: Option<Rgba>,
    pub iterations: usize,
    pub seed: u64,
}

type ColorSet = BTreeSet<Rgba>;

#[derive(Debug, Clone, Serialize)]
pub struct Violation {
    pub tile_x: usize,
    pub tile_y: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub tiles: [usize; 2],
    pub backdrop: Option<String>,
    pub subpalettes: Vec<Vec<String>>,
    pub capacity: usize,
    pub unique_color_sets: usize,
    pub greedy_cost: usize,
    pub refined_cost: usize,
    pub assignment: Vec<Vec<usize>>,
    pub violations: Vec<Violation>,
    pub violation_count: usize,
    pub ok: bool,
}

/// Result of the solver, kept for `fix`.
#[derive(Debug, Clone)]
pub struct Solution {
    pub palettes: Vec<Vec<Rgba>>,
    pub tile_palette: Vec<usize>,
    pub report: Report,
}

fn tile_sets(img: &Img, o: &Options) -> Vec<(ColorSet, HashMap<Rgba, usize>)> {
    let (tw, th) = (img.w / o.tile_w, img.h / o.tile_h);
    let mut out = Vec::with_capacity(tw * th);
    for ty in 0..th {
        for tx in 0..tw {
            let mut set = ColorSet::new();
            let mut freq = HashMap::new();
            for y in 0..o.tile_h {
                for x in 0..o.tile_w {
                    let c = norm(img.get(tx * o.tile_w + x, ty * o.tile_h + y));
                    if Some(c) != o.backdrop {
                        set.insert(c);
                        *freq.entry(c).or_insert(0) += 1;
                    }
                }
            }
            out.push((set, freq));
        }
    }
    out
}

/// Per-palette colour reference counts; the union is the key set.
#[derive(Clone)]
struct Pal(HashMap<Rgba, usize>);

impl Pal {
    fn add(&mut self, s: &ColorSet) {
        for c in s {
            *self.0.entry(*c).or_insert(0) += 1;
        }
    }
    fn remove(&mut self, s: &ColorSet) {
        for c in s {
            if let Some(n) = self.0.get_mut(c) {
                *n -= 1;
                if *n == 0 {
                    self.0.remove(c);
                }
            }
        }
    }
    fn grow(&self, s: &ColorSet) -> usize {
        s.iter().filter(|c| !self.0.contains_key(*c)).count()
    }
}

fn pal_cost(len: usize, cap: usize) -> usize {
    1000 * len.saturating_sub(cap) + len
}

fn total_cost(pals: &[Pal], cap: usize) -> usize {
    pals.iter().map(|p| pal_cost(p.0.len(), cap)).sum()
}

/// Greedy assignment of unique sets (sorted by size, largest first).
fn greedy(sets: &[ColorSet], k: usize, cap: usize) -> (Vec<usize>, Vec<Pal>) {
    let mut order: Vec<usize> = (0..sets.len()).collect();
    order.sort_by(|a, b| {
        sets[*b]
            .len()
            .cmp(&sets[*a].len())
            .then(sets[*a].cmp(&sets[*b]))
    });
    let mut pals: Vec<Pal> = Vec::new();
    let mut assign = vec![0; sets.len()];
    for &i in &order {
        let s = &sets[i];
        let best_fit = pals
            .iter()
            .enumerate()
            .filter(|(_, p)| p.0.len() + p.grow(s) <= cap)
            .min_by_key(|(j, p)| (p.grow(s), usize::MAX - p.0.len(), *j))
            .map(|(j, _)| j);
        let j = match best_fit {
            Some(j) => j,
            None if pals.len() < k => {
                pals.push(Pal(HashMap::new()));
                pals.len() - 1
            }
            None => (0..pals.len())
                .min_by_key(|j| (pals[*j].0.len() + pals[*j].grow(s), *j))
                .unwrap_or(0),
        };
        pals[j].add(s);
        assign[i] = j;
    }
    while pals.len() < k {
        pals.push(Pal(HashMap::new()));
    }
    (assign, pals)
}

/// Seeded local search: random move/swap steps, accepting non-worsening ones.
fn refine(
    sets: &[ColorSet],
    assign: &mut [usize],
    pals: &mut [Pal],
    cap: usize,
    iters: usize,
    rng: &mut Rng,
) {
    let k = pals.len();
    if k < 2 || sets.is_empty() {
        return;
    }
    for _ in 0..iters {
        let i = rng.below(sets.len());
        let from = assign[i];
        let to = rng.below(k);
        if to == from {
            continue;
        }
        let before = pal_cost(pals[from].0.len(), cap) + pal_cost(pals[to].0.len(), cap);
        if rng.below(2) == 0 {
            // move
            pals[from].remove(&sets[i]);
            pals[to].add(&sets[i]);
            let after = pal_cost(pals[from].0.len(), cap) + pal_cost(pals[to].0.len(), cap);
            if after <= before {
                assign[i] = to;
            } else {
                pals[to].remove(&sets[i]);
                pals[from].add(&sets[i]);
            }
        } else {
            // swap with a random member of the target palette
            let members: Vec<usize> = (0..sets.len()).filter(|m| assign[*m] == to).collect();
            if members.is_empty() {
                continue;
            }
            let m = members[rng.below(members.len())];
            pals[from].remove(&sets[i]);
            pals[to].remove(&sets[m]);
            pals[from].add(&sets[m]);
            pals[to].add(&sets[i]);
            let after = pal_cost(pals[from].0.len(), cap) + pal_cost(pals[to].0.len(), cap);
            if after <= before {
                assign[i] = to;
                assign[m] = from;
            } else {
                pals[from].remove(&sets[m]);
                pals[to].remove(&sets[i]);
                pals[from].add(&sets[i]);
                pals[to].add(&sets[m]);
            }
        }
    }
}

pub fn solve(img: &Img, o: &Options) -> Result<Solution> {
    if o.tile_w == 0
        || o.tile_h == 0
        || !img.w.is_multiple_of(o.tile_w)
        || !img.h.is_multiple_of(o.tile_h)
    {
        return Err(RetroError::invalid(format!(
            "image {}x{} is not a multiple of the {}x{} tile",
            img.w, img.h, o.tile_w, o.tile_h
        )));
    }
    if o.subpalettes == 0 || o.colors_per_sub < 1 + o.backdrop.is_some() as usize {
        return Err(RetroError::invalid(
            "need at least one sub-palette with a free slot",
        ));
    }
    let cap = o.colors_per_sub - o.backdrop.is_some() as usize;
    let tiles = tile_sets(img, o);
    let mut uniq: Vec<ColorSet> = Vec::new();
    let mut idx: HashMap<ColorSet, usize> = HashMap::new();
    let tile_set: Vec<usize> = tiles
        .iter()
        .map(|(s, _)| {
            *idx.entry(s.clone()).or_insert_with(|| {
                uniq.push(s.clone());
                uniq.len() - 1
            })
        })
        .collect();
    // Sets larger than a sub-palette can never fit: keep them out of the
    // packing so they do not distort it, then attach each one to the
    // sub-palette it overlaps most (fix remaps it there).
    let packable: Vec<usize> = (0..uniq.len()).filter(|i| uniq[*i].len() <= cap).collect();
    let psets: Vec<ColorSet> = packable.iter().map(|i| uniq[*i].clone()).collect();
    let (passign, mut pals) = greedy(&psets, o.subpalettes, cap);
    let mut passign = passign;
    let greedy_cost = total_cost(&pals, cap);
    let mut rng = Rng::new(o.seed);
    refine(&psets, &mut passign, &mut pals, cap, o.iterations, &mut rng);
    let refined_cost = total_cost(&pals, cap);
    let mut assign = vec![0usize; uniq.len()];
    for (k, i) in packable.iter().enumerate() {
        assign[*i] = passign[k];
    }
    for (i, set) in uniq.iter().enumerate().filter(|(_, s)| s.len() > cap) {
        assign[i] = (0..pals.len())
            .max_by_key(|p| {
                (
                    set.iter().filter(|c| pals[*p].0.contains_key(*c)).count(),
                    usize::MAX - p,
                )
            })
            .unwrap_or(0);
    }

    // Stable palette colour order: by total pixel usage, then colour value.
    let mut usage: Vec<HashMap<Rgba, usize>> = vec![HashMap::new(); pals.len()];
    for (t, (_, freq)) in tiles.iter().enumerate() {
        let p = assign[tile_set[t]];
        for (c, n) in freq.iter().filter(|(c, _)| pals[p].0.contains_key(*c)) {
            *usage[p].entry(*c).or_insert(0) += n;
        }
    }
    let palettes: Vec<Vec<Rgba>> = pals
        .iter()
        .enumerate()
        .map(|(p, pal)| {
            let mut cs: Vec<Rgba> = pal.0.keys().copied().collect();
            cs.sort_by(|a, b| usage[p].get(b).cmp(&usage[p].get(a)).then(a.cmp(b)));
            cs
        })
        .collect();

    let tw = img.w / o.tile_w;
    let tile_palette: Vec<usize> = tile_set.iter().map(|s| assign[*s]).collect();
    let mut violations = Vec::new();
    for (t, (set, _)) in tiles.iter().enumerate() {
        let p = tile_palette[t];
        let reason = if set.len() > cap {
            Some(format!(
                "tile uses {} colours, limit {}",
                set.len() + o.backdrop.is_some() as usize,
                o.colors_per_sub
            ))
        } else if palettes[p].len() > cap {
            Some(format!(
                "sub-palette {p} would need {} colours, limit {cap}",
                palettes[p].len()
            ))
        } else {
            None
        };
        if let Some(reason) = reason {
            violations.push(Violation {
                tile_x: t % tw,
                tile_y: t / tw,
                reason,
            });
        }
    }
    let hexes = |cs: &[Rgba]| -> Vec<String> {
        o.backdrop
            .iter()
            .chain(cs.iter())
            .map(|c| hex_color(*c))
            .collect()
    };
    let report = Report {
        tiles: [tw, img.h / o.tile_h],
        backdrop: o.backdrop.map(hex_color),
        subpalettes: palettes.iter().map(|p| hexes(p)).collect(),
        capacity: o.colors_per_sub,
        unique_color_sets: uniq.len(),
        greedy_cost,
        refined_cost,
        assignment: tile_palette.chunks(tw).map(|r| r.to_vec()).collect(),
        violation_count: violations.len(),
        ok: violations.is_empty(),
        violations: violations.into_iter().take(64).collect(),
    };
    Ok(Solution {
        palettes,
        tile_palette,
        report,
    })
}

/// Trim every sub-palette to capacity and remap pixels to the nearest kept
/// colour of their tile's sub-palette.
pub fn fix(img: &Img, o: &Options, sol: &Solution) -> Img {
    let cap = o.colors_per_sub - o.backdrop.is_some() as usize;
    let mut kept: Vec<Vec<Rgba>> = sol
        .palettes
        .iter()
        .map(|p| p.iter().take(cap).copied().collect())
        .collect();
    let tw = img.w / o.tile_w;
    // Spare slots go to the most-used colours of tiles that still do not fit.
    for (t, &p) in sol.tile_palette.iter().enumerate() {
        let (tx, ty) = (t % tw, t / tw);
        let mut freq: HashMap<Rgba, usize> = HashMap::new();
        for y in 0..o.tile_h {
            for x in 0..o.tile_w {
                let c = norm(img.get(tx * o.tile_w + x, ty * o.tile_h + y));
                if Some(c) != o.backdrop && !kept[p].contains(&c) {
                    *freq.entry(c).or_insert(0) += 1;
                }
            }
        }
        let mut extra: Vec<(Rgba, usize)> = freq.into_iter().collect();
        extra.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (c, _) in extra {
            if kept[p].len() >= cap {
                break;
            }
            kept[p].push(c);
        }
    }
    for k in &mut kept {
        k.extend(o.backdrop);
    }
    let mut out = img.clone();
    for (t, &p) in sol.tile_palette.iter().enumerate() {
        let (tx, ty) = (t % tw, t / tw);
        for y in 0..o.tile_h {
            for x in 0..o.tile_w {
                let (px, py) = (tx * o.tile_w + x, ty * o.tile_h + y);
                let c = norm(img.get(px, py));
                if kept[p].contains(&c) {
                    continue;
                }
                let best = kept[p]
                    .iter()
                    .copied()
                    .min_by(|a, b| color_dist(*a, c).total_cmp(&color_dist(*b, c)))
                    .unwrap_or(c);
                out.set(px, py, best);
            }
        }
    }
    out
}

/// Parse `auto`, `none` or `#rrggbb` into a backdrop colour.
pub fn parse_backdrop(s: &str, img: &Img) -> Result<Option<Rgba>> {
    match s {
        "none" => Ok(None),
        "auto" => {
            if img.px.iter().any(|p| p[3] == 0) {
                return Ok(Some([0, 0, 0, 0]));
            }
            let mut f: HashMap<Rgba, usize> = HashMap::new();
            for p in &img.px {
                *f.entry(*p).or_insert(0) += 1;
            }
            Ok(f.into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
                .map(|e| e.0))
        }
        h => {
            let h = h.trim_start_matches('#');
            if h.len() != 6 {
                return Err(RetroError::invalid(format!("bad colour '{s}'")));
            }
            let v = u32::from_str_radix(h, 16)
                .map_err(|_| RetroError::invalid(format!("bad colour '{s}'")))?;
            Ok(Some([(v >> 16) as u8, (v >> 8) as u8, v as u8, 255]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rgba = [255, 0, 0, 255];
    const G: Rgba = [0, 255, 0, 255];
    const B: Rgba = [0, 0, 255, 255];
    const W: Rgba = [255, 255, 255, 255];
    const K: Rgba = [0, 0, 0, 255];

    fn img_of(tiles: &[&[Rgba]]) -> Img {
        let mut img = Img::new(8 * tiles.len(), 8, K);
        for (t, cols) in tiles.iter().enumerate() {
            for (i, c) in cols.iter().enumerate() {
                img.fill_rect(t * 8 + i, 0, 1, 8, *c);
            }
        }
        img
    }

    fn opts(k: usize, c: usize) -> Options {
        Options {
            tile_w: 8,
            tile_h: 8,
            subpalettes: k,
            colors_per_sub: c,
            backdrop: Some(K),
            iterations: 2000,
            seed: 1,
        }
    }

    #[test]
    fn subset_tiles_share_a_palette() {
        let img = img_of(&[&[R, G, B], &[R, G], &[B], &[W]]);
        let sol = solve(&img, &opts(2, 4)).unwrap();
        assert!(sol.report.ok, "{:?}", sol.report.violations);
        assert_eq!(sol.tile_palette[0], sol.tile_palette[1]);
        assert_eq!(sol.tile_palette[0], sol.tile_palette[2]);
    }

    #[test]
    fn overflow_is_reported_and_fix_resolves_it() {
        let img = img_of(&[&[R, G, B, W]]);
        let o = opts(1, 4);
        let sol = solve(&img, &o).unwrap();
        assert!(!sol.report.ok);
        let fixed = fix(&img, &o, &sol);
        assert!(solve(&fixed, &o).unwrap().report.ok);
    }

    #[test]
    fn refinement_never_worsens_greedy() {
        let img = img_of(&[&[R, G], &[B, W], &[R, B], &[G, W], &[R, W]]);
        let sol = solve(&img, &opts(3, 3)).unwrap();
        assert!(sol.report.refined_cost <= sol.report.greedy_cost);
        assert_eq!(parse_backdrop("#ff0000", &img).unwrap(), Some(R));
    }
}
