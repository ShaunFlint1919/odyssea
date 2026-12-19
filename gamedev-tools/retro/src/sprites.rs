//! `retro-sprites`: cut sprite-sheet frames into fixed-size hardware sprites
//! and simulate scanline limits for a scene, producing a flicker plan.
//!
//! **Layout.** Each frame is split into horizontal bands of the hardware
//! sprite height. For every vertical offset of the band grid (0..sprite_h)
//! each band is covered optimally with sprite-width intervals (greedy
//! left-to-right interval cover is optimal in 1D), and the offset with the
//! fewest sprites wins. Identical pieces (also mirrored) share a tile.
//!
//! **Scene.** Objects place frames on screen; every hardware sprite is
//! rasterised to per-scanline counts. Lines above `max_per_line` drop
//! sprites. The flicker planner rotates the object order each frame over a
//! cycle of `L` frames and searches cycle length and rotation step to
//! maximise the worst object's visible fraction.

use crate::common::{norm, Img, Result, RetroError, Rgba, Rng};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Hardware {
    #[serde(default = "d8")]
    pub sprite_w: usize,
    #[serde(default = "d8")]
    pub sprite_h: usize,
    #[serde(default = "d8")]
    pub max_per_line: usize,
    #[serde(default = "d64")]
    pub max_total: usize,
    #[serde(default = "d240")]
    pub screen_h: usize,
}
fn d8() -> usize {
    8
}
fn d64() -> usize {
    64
}
fn d240() -> usize {
    240
}

#[derive(Debug, Clone, Serialize)]
pub struct Piece {
    pub dx: i32,
    pub dy: i32,
    pub tile: usize,
    pub hflip: bool,
    pub vflip: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameLayout {
    pub frame: usize,
    pub band_offset: usize,
    pub sprites: usize,
    pub naive_grid_sprites: usize,
    pub pieces: Vec<Piece>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Layout {
    pub frames: Vec<FrameLayout>,
    pub unique_tiles: usize,
    pub total_sprites: usize,
}

fn opaque(img: &Img, x: i64, y: i64) -> bool {
    x >= 0
        && y >= 0
        && (x as usize) < img.w
        && (y as usize) < img.h
        && img.get(x as usize, y as usize)[3] != 0
}

/// Cover one frame (region of the sheet) with sprites for a band offset.
fn cover(
    img: &Img,
    fx: usize,
    fy: usize,
    fw: usize,
    fh: usize,
    hw: &Hardware,
    off: usize,
) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut top = -(off as i64);
    while top < fh as i64 {
        // Opaque columns in this band.
        let cols: Vec<bool> = (0..fw as i64)
            .map(|x| {
                (top..top + hw.sprite_h as i64)
                    .any(|y| y >= 0 && y < fh as i64 && opaque(img, fx as i64 + x, fy as i64 + y))
            })
            .collect();
        let mut x = 0usize;
        while x < fw {
            if cols[x] {
                out.push((x as i32, top as i32));
                x += hw.sprite_w;
            } else {
                x += 1;
            }
        }
        top += hw.sprite_h as i64;
    }
    out
}

fn grab(
    img: &Img,
    x0: i64,
    y0: i64,
    w: usize,
    h: usize,
    clip: (usize, usize, usize, usize),
) -> Vec<Rgba> {
    let (fx, fy, fw, fh) = clip;
    let mut v = Vec::with_capacity(w * h);
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let (ax, ay) = (x0 + x, y0 + y);
            let inside = ax >= fx as i64
                && ay >= fy as i64
                && ax < (fx + fw) as i64
                && ay < (fy + fh) as i64;
            v.push(if inside && opaque(img, ax, ay) {
                norm(img.get(ax as usize, ay as usize))
            } else {
                [0, 0, 0, 0]
            });
        }
    }
    v
}

fn mirror(p: &[Rgba], w: usize, h: usize, hf: bool, vf: bool) -> Vec<Rgba> {
    let mut o = vec![[0u8; 4]; p.len()];
    for y in 0..h {
        for x in 0..w {
            let sx = if hf { w - 1 - x } else { x };
            let sy = if vf { h - 1 - y } else { y };
            o[y * w + x] = p[sy * w + sx];
        }
    }
    o
}

pub fn layout(sheet: &Img, frame_w: usize, frame_h: usize, hw: &Hardware) -> Result<Layout> {
    if frame_w == 0
        || frame_h == 0
        || !sheet.w.is_multiple_of(frame_w)
        || !sheet.h.is_multiple_of(frame_h)
    {
        return Err(RetroError::invalid(
            "sheet size must be a multiple of the frame size",
        ));
    }
    if hw.sprite_w == 0 || hw.sprite_h == 0 {
        return Err(RetroError::invalid("sprite size must be non-zero"));
    }
    let cols = sheet.w / frame_w;
    let n = cols * (sheet.h / frame_h);
    let mut tiles: HashMap<Vec<Rgba>, usize> = HashMap::new();
    let mut frames = Vec::new();
    for f in 0..n {
        let (fx, fy) = ((f % cols) * frame_w, (f / cols) * frame_h);
        let naive = cover_grid(sheet, fx, fy, frame_w, frame_h, hw);
        let (off, best) = (0..hw.sprite_h)
            .map(|o| (o, cover(sheet, fx, fy, frame_w, frame_h, hw, o)))
            .min_by_key(|(o, c)| (c.len(), *o))
            .unwrap_or((0, Vec::new()));
        let mut pieces = Vec::new();
        for (dx, dy) in best {
            let px = grab(
                sheet,
                fx as i64 + dx as i64,
                fy as i64 + dy as i64,
                hw.sprite_w,
                hw.sprite_h,
                (fx, fy, frame_w, frame_h),
            );
            let mut hit = None;
            for (hf, vf) in [(false, false), (true, false), (false, true), (true, true)] {
                if let Some(&t) = tiles.get(&mirror(&px, hw.sprite_w, hw.sprite_h, hf, vf)) {
                    hit = Some((t, hf, vf));
                    break;
                }
            }
            let (tile, hflip, vflip) = hit.unwrap_or_else(|| {
                let t = tiles.len();
                tiles.insert(px, t);
                (t, false, false)
            });
            pieces.push(Piece {
                dx,
                dy,
                tile,
                hflip,
                vflip,
            });
        }
        frames.push(FrameLayout {
            frame: f,
            band_offset: off,
            sprites: pieces.len(),
            naive_grid_sprites: naive,
            pieces,
        });
    }
    let total = frames.iter().map(|f| f.sprites).sum();
    Ok(Layout {
        frames,
        unique_tiles: tiles.len(),
        total_sprites: total,
    })
}

/// Baseline: fixed grid aligned to the frame origin.
fn cover_grid(img: &Img, fx: usize, fy: usize, fw: usize, fh: usize, hw: &Hardware) -> usize {
    let mut n = 0;
    for gy in (0..fh).step_by(hw.sprite_h) {
        for gx in (0..fw).step_by(hw.sprite_w) {
            let any = (gy..(gy + hw.sprite_h).min(fh)).any(|y| {
                (gx..(gx + hw.sprite_w).min(fw))
                    .any(|x| opaque(img, (fx + x) as i64, (fy + y) as i64))
            });
            n += any as usize;
        }
    }
    n
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneObject {
    pub name: String,
    pub frame: usize,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Scene {
    pub sheet: String,
    pub frame_w: usize,
    pub frame_h: usize,
    #[serde(default = "default_hw")]
    pub hardware: Hardware,
    #[serde(default, rename = "object")]
    pub objects: Vec<SceneObject>,
}
fn default_hw() -> Hardware {
    Hardware {
        sprite_w: 8,
        sprite_h: 8,
        max_per_line: 8,
        max_total: 64,
        screen_h: 240,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FlickerPlan {
    pub cycle_frames: usize,
    pub rotation_step: usize,
    pub min_visibility: f32,
    pub visibility: Vec<(String, f32)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SceneReport {
    pub objects: usize,
    pub hardware_sprites: usize,
    pub max_total: usize,
    pub max_per_line: usize,
    pub peak_line_count: usize,
    pub overflow_lines: Vec<(usize, usize)>,
    pub line_counts: Vec<usize>,
    pub flicker: Option<FlickerPlan>,
    pub problems: Vec<String>,
    pub ok: bool,
}

/// Lines covered by each object's hardware sprites (screen-clipped).
fn object_spans(scene: &Scene, lay: &Layout) -> Result<Vec<Vec<(usize, usize)>>> {
    let hw = &scene.hardware;
    scene
        .objects
        .iter()
        .map(|o| {
            let f = lay.frames.get(o.frame).ok_or_else(|| {
                RetroError::invalid(format!(
                    "object '{}' uses frame {} but the sheet has {}",
                    o.name,
                    o.frame,
                    lay.frames.len()
                ))
            })?;
            Ok(f.pieces
                .iter()
                .filter_map(|p| {
                    let top = o.y + p.dy;
                    let bot = top + hw.sprite_h as i32;
                    let (a, b) = (top.max(0), bot.min(hw.screen_h as i32));
                    (a < b).then_some((a as usize, b as usize))
                })
                .collect())
        })
        .collect()
}

/// Simulate one frame: returns for every object whether all its sprites drew.
fn simulate(
    spans: &[Vec<(usize, usize)>],
    order: &[usize],
    limit: usize,
    screen_h: usize,
) -> Vec<bool> {
    let mut used = vec![0usize; screen_h];
    let mut vis = vec![true; spans.len()];
    for &o in order {
        for &(a, b) in &spans[o] {
            // Hardware evaluates per line; a sprite missing any line is "broken".
            let mut whole = true;
            for c in &mut used[a..b] {
                if *c < limit {
                    *c += 1;
                } else {
                    whole = false;
                }
            }
            if !whole {
                vis[o] = false;
            }
        }
    }
    vis
}

pub fn plan_flicker(
    spans: &[Vec<(usize, usize)>],
    names: &[String],
    hw: &Hardware,
    max_cycle: usize,
    seed: u64,
) -> FlickerPlan {
    let n = spans.len().max(1);
    let mut rng = Rng::new(seed);
    let mut steps: Vec<usize> = (1..n).collect();
    rng.shuffle(&mut steps);
    steps.truncate(48);
    steps.insert(0, 1);
    let mut best: Option<FlickerPlan> = None;
    for cycle in 1..=max_cycle.max(1) {
        for &step in &steps {
            let mut count = vec![0usize; spans.len()];
            for f in 0..cycle {
                let order: Vec<usize> = (0..spans.len()).map(|i| (i + f * step) % n).collect();
                for (o, v) in simulate(spans, &order, hw.max_per_line, hw.screen_h)
                    .into_iter()
                    .enumerate()
                {
                    count[o] += v as usize;
                }
            }
            let vis: Vec<f32> = count.iter().map(|c| *c as f32 / cycle as f32).collect();
            let min = vis.iter().copied().fold(1.0f32, f32::min);
            let better = match &best {
                None => true,
                Some(b) => min > b.min_visibility + 1e-6,
            };
            if better {
                best = Some(FlickerPlan {
                    cycle_frames: cycle,
                    rotation_step: step,
                    min_visibility: min,
                    visibility: names.iter().cloned().zip(vis).collect(),
                });
            }
        }
        if best.as_ref().is_some_and(|b| b.min_visibility >= 1.0) {
            break;
        }
    }
    best.unwrap_or(FlickerPlan {
        cycle_frames: 1,
        rotation_step: 1,
        min_visibility: 1.0,
        visibility: Vec::new(),
    })
}

pub fn analyse_scene(
    scene: &Scene,
    lay: &Layout,
    allow_flicker: bool,
    max_cycle: usize,
    seed: u64,
) -> Result<SceneReport> {
    let hw = &scene.hardware;
    let spans = object_spans(scene, lay)?;
    let mut lines = vec![0usize; hw.screen_h];
    for s in spans.iter().flatten() {
        for c in &mut lines[s.0..s.1] {
            *c += 1;
        }
    }
    let total: usize = spans.iter().map(|s| s.len()).sum();
    let overflow: Vec<(usize, usize)> = lines
        .iter()
        .enumerate()
        .filter(|(_, c)| **c > hw.max_per_line)
        .map(|(i, c)| (i, *c))
        .collect();
    let mut problems = Vec::new();
    if total > hw.max_total {
        problems.push(format!(
            "{total} hardware sprites exceed the {} sprite table",
            hw.max_total
        ));
    }
    let names: Vec<String> = scene.objects.iter().map(|o| o.name.clone()).collect();
    let flicker = (!overflow.is_empty()).then(|| plan_flicker(&spans, &names, hw, max_cycle, seed));
    if !overflow.is_empty() {
        if !allow_flicker {
            problems.push(format!(
                "{} scanlines exceed {} sprites per line",
                overflow.len(),
                hw.max_per_line
            ));
        } else if let Some(f) = &flicker {
            if f.min_visibility <= 0.0 {
                problems.push(format!(
                    "flicker over {} frames still leaves an object never fully visible",
                    f.cycle_frames
                ));
            }
        }
    }
    Ok(SceneReport {
        objects: scene.objects.len(),
        hardware_sprites: total,
        max_total: hw.max_total,
        max_per_line: hw.max_per_line,
        peak_line_count: lines.iter().copied().max().unwrap_or(0),
        overflow_lines: overflow,
        line_counts: lines,
        flicker,
        ok: problems.is_empty(),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw() -> Hardware {
        Hardware {
            sprite_w: 8,
            sprite_h: 8,
            max_per_line: 2,
            max_total: 64,
            screen_h: 32,
        }
    }

    #[test]
    fn band_offset_beats_naive_grid() {
        // 8x8 opaque square placed at (4,4) inside a 16x16 frame: the naive
        // grid needs 4 sprites, the optimiser needs 1.
        let mut img = Img::new(16, 16, [0, 0, 0, 0]);
        img.fill_rect(4, 4, 8, 8, [200, 50, 50, 255]);
        let l = layout(&img, 16, 16, &hw()).unwrap();
        assert_eq!(l.frames[0].naive_grid_sprites, 4);
        assert_eq!(l.frames[0].sprites, 1);
    }

    #[test]
    fn mirrored_pieces_share_tiles() {
        let mut img = Img::new(16, 8, [0, 0, 0, 0]);
        img.fill_rect(0, 0, 16, 8, [1, 2, 3, 255]);
        img.set(0, 0, [9, 9, 9, 255]);
        img.set(15, 0, [9, 9, 9, 255]);
        let l = layout(&img, 16, 8, &hw()).unwrap();
        assert_eq!(l.frames[0].sprites, 2);
        assert_eq!(l.unique_tiles, 1);
    }

    #[test]
    fn flicker_makes_everyone_visible() {
        // Three single-sprite objects on the same lines, limit 2.
        let spans = vec![vec![(0, 8)], vec![(0, 8)], vec![(0, 8)]];
        let names = vec!["a".into(), "b".into(), "c".into()];
        let one = simulate(&spans, &[0, 1, 2], 2, 32);
        assert_eq!(one, vec![true, true, false]);
        let plan = plan_flicker(&spans, &names, &hw(), 4, 3);
        assert!(plan.min_visibility > 0.0);
        assert!(plan.cycle_frames >= 2);
    }
}
