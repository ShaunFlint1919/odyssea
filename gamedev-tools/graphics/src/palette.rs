//! `gfx-palette`: median-cut colour quantisation with Floyd–Steinberg or
//! ordered (Bayer) dithering, fixed-palette remapping, and a palette
//! compliance checker for pixel-art assets.

use crate::common::{read_text, u8_level, GfxError, ImageF, Result, U8_LEVELS};
use serde::Serialize;
use std::path::Path;

pub type Rgb = [f32; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dither {
    None,
    FloydSteinberg,
    Ordered,
}

pub fn to_hex(c: Rgb) -> String {
    let b = c.map(crate::common::to_u8);
    format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2])
}

pub fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([
        ((v >> 16) & 255) as f32 / 255.0,
        ((v >> 8) & 255) as f32 / 255.0,
        (v & 255) as f32 / 255.0,
    ])
}

/// Load a palette: `.hex` (one colour per line), `.gpl` (GIMP) or JSON array
/// of hex strings.
pub fn load_palette(path: &Path) -> Result<Vec<Rgb>> {
    let text = read_text(path)?;
    let what = path.display().to_string();
    let mut out = Vec::new();
    if text.trim_start().starts_with('[') {
        let v: Vec<String> =
            serde_json::from_str(&text).map_err(|e| GfxError::parse(&what, e.to_string()))?;
        for s in v {
            out.push(
                parse_hex(&s).ok_or_else(|| GfxError::parse(&what, format!("bad colour {s}")))?,
            );
        }
    } else {
        for (i, line) in text.lines().enumerate() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') && l.len() != 7 || l.starts_with("GIMP") {
                continue;
            }
            if l.starts_with("Name:") || l.starts_with("Columns:") || l.starts_with(';') {
                continue;
            }
            let nums: Vec<u8> = l
                .split_whitespace()
                .take(3)
                .filter_map(|t| t.parse().ok())
                .collect();
            let c = if nums.len() == 3 {
                Some([nums[0], nums[1], nums[2]].map(|v| v as f32 / 255.0))
            } else {
                parse_hex(l)
            };
            out.push(
                c.ok_or_else(|| GfxError::parse(&what, format!("line {}: bad colour", i + 1)))?,
            );
        }
    }
    if out.is_empty() {
        return Err(GfxError::parse(what, "palette is empty"));
    }
    Ok(out)
}

/// Median cut: recursively split the box with the largest (range × count)
/// along its widest channel at the median, then average each box.
pub fn median_cut(img: &ImageF, k: usize, alpha_cutoff: f32) -> Vec<Rgb> {
    let opaque = || {
        img.px
            .iter()
            .filter(|p| p[3] > alpha_cutoff)
            .map(|p| [p[0], p[1], p[2]])
    };
    // Fast path: PNG-decoded colours are exact 8-bit levels, so the cut can
    // run on bytes. Every quantity (ranges, sort order, sums) is computed
    // from the identical f32 values, so the palette is bit-identical.
    let mut levels: Option<Vec<[u8; 4]>> = Some(Vec::new());
    for p in opaque() {
        match (u8_level(p[0]), u8_level(p[1]), u8_level(p[2]), &mut levels) {
            (Some(r), Some(g), Some(b), Some(v)) => v.push([r, g, b, 0]),
            _ => {
                levels = None;
                break;
            }
        }
    }
    if levels.as_ref().is_some_and(|v| v.is_empty()) {
        return vec![[0.0; 3]];
    }
    let mut pal: Vec<Rgb> = match levels {
        Some(mut c8) => {
            let lv = &U8_LEVELS;
            let range_of = |c: &[[u8; 4]]| -> (usize, f32) {
                if c.is_empty() {
                    return (0, -1.0);
                }
                // Lane-wise min/max over groups of 4 colours (vectorises).
                let mut lo = [255u8; 16];
                let mut hi = [0u8; 16];
                let chunks = c.chunks_exact(4);
                let rest = chunks.remainder();
                for v in c[..c.len() - rest.len()].as_flattened().chunks_exact(16) {
                    for j in 0..16 {
                        lo[j] = lo[j].min(v[j]);
                        hi[j] = hi[j].max(v[j]);
                    }
                }
                for p in rest {
                    for i in 0..4 {
                        lo[i] = lo[i].min(p[i]);
                        hi[i] = hi[i].max(p[i]);
                    }
                }
                let lo: [u8; 3] =
                    std::array::from_fn(|i| lo[i].min(lo[i + 4]).min(lo[i + 8]).min(lo[i + 12]));
                let hi: [u8; 3] =
                    std::array::from_fn(|i| hi[i].max(hi[i + 4]).max(hi[i + 8]).max(hi[i + 12]));
                (0..3)
                    .map(|i| (i, lv[hi[i] as usize] - lv[lo[i] as usize]))
                    .fold((0, -1.0), |a, b| if b.1 > a.1 { b } else { a })
            };
            let mut scratch = Vec::new();
            let boxes = cut_boxes(&mut c8, k, range_of, |c, ch| {
                counting_sort_bytes(c, ch, &mut scratch)
            });
            box_means(&c8, &boxes, |p, i| lv[p[i] as usize])
        }
        None => {
            let mut colors: Vec<Rgb> = opaque().collect();
            let range_of = |c: &[Rgb]| -> (usize, f32) {
                let mut lo = [f32::MAX; 3];
                let mut hi = [f32::MIN; 3];
                for p in c {
                    for i in 0..3 {
                        lo[i] = lo[i].min(p[i]);
                        hi[i] = hi[i].max(p[i]);
                    }
                }
                (0..3)
                    .map(|i| (i, hi[i] - lo[i]))
                    .fold((0, -1.0), |a, b| if b.1 > a.1 { b } else { a })
            };
            let mut scratch = Vec::new();
            let boxes = cut_boxes(&mut colors, k, range_of, |c, ch| {
                stable_sort_by_channel(c, ch, &mut scratch)
            });
            box_means(&colors, &boxes, |p, i| p[i])
        }
    };
    pal.sort_by(|a, b| {
        crate::common::luma(a[0], a[1], a[2]).total_cmp(&crate::common::luma(b[0], b[1], b[2]))
    });
    pal.dedup_by(|a, b| to_hex(*a) == to_hex(*b));
    pal
}

/// Unsigned key whose order matches `f32::total_cmp`.
fn total_key(v: f32) -> u32 {
    let b = v.to_bits();
    if b >> 31 == 1 {
        !b
    } else {
        b | 0x8000_0000
    }
}

/// Median-cut splitting: repeatedly split the box with the largest
/// (range × sqrt(count)) along its widest channel at the median of a stable
/// sort. Boxes are index ranges into `colors`; each caches its widest
/// channel and range (min/max are order-independent, so sorting a box never
/// changes them).
fn cut_boxes<T>(
    colors: &mut [T],
    k: usize,
    range_of: impl Fn(&[T]) -> (usize, f32),
    mut sort: impl FnMut(&mut [T], usize),
) -> Vec<(usize, usize)> {
    let mut boxes: Vec<(usize, usize)> = vec![(0, colors.len())];
    let mut ranges: Vec<(usize, f32)> = vec![range_of(colors)];
    while boxes.len() < k {
        let mut best: Option<(usize, usize, f32)> = None;
        for (bi, &(s, e)) in boxes.iter().enumerate() {
            if e - s < 2 {
                continue;
            }
            let (ch, r) = ranges[bi];
            let score = r * ((e - s) as f32).sqrt();
            if r > 0.0 && best.is_none_or(|b| score > b.2) {
                best = Some((bi, ch, score));
            }
        }
        let Some((bi, ch, _)) = best else { break };
        let (s, e) = boxes[bi];
        sort(&mut colors[s..e], ch);
        let m = s + (e - s) / 2;
        boxes[bi] = (s, m);
        ranges[bi] = range_of(&colors[s..m]);
        boxes.push((m, e));
        ranges.push(range_of(&colors[m..e]));
    }
    boxes
}

/// Mean colour of each box, accumulated in f64 in element order.
fn box_means<T>(
    colors: &[T],
    boxes: &[(usize, usize)],
    val: impl Fn(&T, usize) -> f32,
) -> Vec<Rgb> {
    boxes
        .iter()
        .map(|&(s, e)| {
            let mut acc = [0.0f64; 3];
            for p in &colors[s..e] {
                for (i, a) in acc.iter_mut().enumerate() {
                    *a += val(p, i) as f64;
                }
            }
            let n = (e - s) as f64;
            [
                (acc[0] / n) as f32,
                (acc[1] / n) as f32,
                (acc[2] / n) as f32,
            ]
        })
        .collect()
}

/// Stable counting sort of byte colours on one channel.
fn counting_sort_bytes(c: &mut [[u8; 4]], ch: usize, scratch: &mut Vec<[u8; 4]>) {
    let mut start = [0usize; 256];
    for p in c.iter() {
        start[p[ch] as usize] += 1;
    }
    let mut sum = 0;
    for n in &mut start {
        let t = *n;
        *n = sum;
        sum += t;
    }
    scratch.clear();
    scratch.extend_from_slice(c);
    for p in scratch.iter() {
        let d = &mut start[p[ch] as usize];
        c[*d] = *p;
        *d += 1;
    }
}

/// Stable sort by one channel under `total_cmp`: an LSD radix sort on the
/// total-order key, which yields exactly the order of the stable
/// `sort_by(total_cmp)` it replaces.
fn stable_sort_by_channel(c: &mut [Rgb], ch: usize, scratch: &mut Vec<(u32, Rgb)>) {
    if c.len() < 256 {
        c.sort_by(|a, b| a[ch].total_cmp(&b[ch]));
        return;
    }
    let mut src: Vec<(u32, Rgb)> = c.iter().map(|p| (total_key(p[ch]), *p)).collect();
    scratch.clear();
    scratch.resize(src.len(), (0, [0.0; 3]));
    for shift in [0u32, 11, 22] {
        let mut counts = vec![0usize; 2048];
        for e in &src {
            counts[((e.0 >> shift) & 2047) as usize] += 1;
        }
        if counts.contains(&src.len()) {
            continue; // every key shares this digit: the pass is a no-op
        }
        let mut sum = 0;
        for n in &mut counts {
            let t = *n;
            *n = sum;
            sum += t;
        }
        for e in &src {
            let d = ((e.0 >> shift) & 2047) as usize;
            scratch[counts[d]] = *e;
            counts[d] += 1;
        }
        std::mem::swap(&mut src, scratch);
    }
    for (o, e) in c.iter_mut().zip(&src) {
        *o = e.1;
    }
}

/// Perceptually weighted squared distance (redmean approximation).
fn dist2(a: Rgb, b: Rgb) -> f32 {
    let rm = 0.5 * (a[0] + b[0]);
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (2.0 + rm) * d[0] * d[0] + 4.0 * d[1] * d[1] + (3.0 - rm) * d[2] * d[2]
}

pub fn nearest(pal: &[Rgb], c: Rgb) -> usize {
    let mut best = 0;
    let mut bd = f32::MAX;
    for (i, &p) in pal.iter().enumerate() {
        let d = dist2(p, c);
        if d < bd {
            bd = d;
            best = i;
        }
    }
    best
}

/// Exact accelerated [`nearest`] for queries inside the unit cube.
///
/// The cube is split into `GRID³` cells; for each cell (built lazily) we keep
/// the palette entries whose smallest possible distance to any point of the
/// cell does not exceed the smallest worst-case distance of any entry, plus a
/// margin far above f32 rounding error. Every other entry is provably
/// farther than some candidate, so scanning the candidates in index order
/// with the same strict `<` returns exactly what the full linear scan
/// returns. Queries outside the cube (or palettes outside a safe range) use
/// the linear scan.
struct NearestIndex<'a> {
    pal: &'a [Rgb],
    usable: bool,
    /// Per cell: `u32::MAX` (not built yet) or start offset into `pool`,
    /// where the candidate count precedes the indices.
    cell: Vec<u32>,
    pool: Vec<u16>,
}

const GRID: usize = 32;

impl<'a> NearestIndex<'a> {
    fn new(pal: &'a [Rgb]) -> Self {
        // Below ~16 entries the plain scan is cheaper than the cell lookup.
        // Entries within [-1, 2] keep both redmean weights positive for any
        // query in the unit cube.
        let usable = pal.len() >= 16
            && pal.len() <= u16::MAX as usize
            && pal.iter().flatten().all(|v| (-1.0..=2.0).contains(v));
        NearestIndex {
            pal,
            usable,
            cell: if usable {
                vec![u32::MAX; GRID * GRID * GRID]
            } else {
                Vec::new()
            },
            pool: Vec::new(),
        }
    }

    fn build_cell(&mut self, ci: [usize; 3]) -> u32 {
        let g = GRID as f64;
        let lo: [f64; 3] = ci.map(|i| i as f64 / g - 1e-9);
        let hi: [f64; 3] = ci.map(|i| (i + 1) as f64 / g + 1e-9);
        // Interval of |p - c| over the cell for one channel.
        let span = |p: f64, k: usize| -> (f64, f64) {
            let dmin = if p < lo[k] {
                lo[k] - p
            } else if p > hi[k] {
                p - hi[k]
            } else {
                0.0
            };
            let dmax = (p - lo[k]).abs().max((p - hi[k]).abs());
            (dmin, dmax)
        };
        let bounds: Vec<(f64, f64)> = self
            .pal
            .iter()
            .map(|p| {
                let p = p.map(|v| v as f64);
                let (r0, r1) = span(p[0], 0);
                let (g0, g1) = span(p[1], 1);
                let (b0, b1) = span(p[2], 2);
                let rm_lo = 0.5 * (p[0] + lo[0]);
                let rm_hi = 0.5 * (p[0] + hi[0]);
                let dmin = (2.0 + rm_lo) * r0 * r0 + 4.0 * g0 * g0 + (3.0 - rm_hi) * b0 * b0;
                let dmax = (2.0 + rm_hi) * r1 * r1 + 4.0 * g1 * g1 + (3.0 - rm_lo) * b1 * b1;
                (dmin, dmax)
            })
            .collect();
        let limit = bounds.iter().map(|b| b.1).fold(f64::MAX, f64::min) + 1e-4;
        let start = self.pool.len();
        self.pool.push(0);
        for (i, b) in bounds.iter().enumerate() {
            if b.0 <= limit {
                self.pool.push(i as u16);
            }
        }
        self.pool[start] = (self.pool.len() - start - 1) as u16;
        start as u32
    }

    fn nearest(&mut self, c: Rgb) -> usize {
        if !self.usable || !c.iter().all(|v| (0.0..=1.0).contains(v)) {
            return nearest(self.pal, c);
        }
        let ci = c.map(|v| ((v * GRID as f32) as usize).min(GRID - 1));
        let key = (ci[2] * GRID + ci[1]) * GRID + ci[0];
        let mut at = self.cell[key];
        if at == u32::MAX {
            at = self.build_cell(ci);
            self.cell[key] = at;
        }
        let at = at as usize;
        let n = self.pool[at] as usize;
        let mut best = 0;
        let mut bd = f32::MAX;
        for &i in &self.pool[at + 1..at + 1 + n] {
            let d = dist2(self.pal[i as usize], c);
            if d < bd {
                bd = d;
                best = i as usize;
            }
        }
        best
    }
}

const BAYER4: [[f32; 4]; 4] = [
    [0.0, 8.0, 2.0, 10.0],
    [12.0, 4.0, 14.0, 6.0],
    [3.0, 11.0, 1.0, 9.0],
    [15.0, 7.0, 13.0, 5.0],
];

#[derive(Debug, Serialize)]
pub struct RemapStats {
    pub colors: usize,
    pub mse: f64,
    pub psnr_db: f64,
}

/// Remap `img` onto `pal` with the chosen dither. Alpha is thresholded at
/// `alpha_cutoff` (pixel-art style). Returns the image and error stats.
pub fn remap(
    img: &ImageF,
    pal: &[Rgb],
    dither: Dither,
    strength: f32,
    alpha_cutoff: f32,
) -> (ImageF, RemapStats) {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = ImageF::new(img.width, img.height);
    // Error-diffusion rows (current and next), reused across the image.
    let mut err_cur = vec![[0.0f32; 3]; w + 2];
    let mut err_next = vec![[0.0f32; 3]; w + 2];
    let mut sq = 0.0f64;
    let mut n = 0usize;
    let spread = 1.0 / pal.len().max(2) as f32;
    let mut index = NearestIndex::new(pal);
    for y in 0..h {
        let serp = y % 2 == 1 && dither == Dither::FloydSteinberg;
        for i in 0..w {
            let x = if serp { w - 1 - i } else { i };
            let p = img.px[y * w + x];
            if p[3] <= alpha_cutoff {
                out.px[y * w + x] = [0.0; 4];
                continue;
            }
            let mut c = [p[0], p[1], p[2]];
            match dither {
                Dither::None => {}
                Dither::FloydSteinberg => {
                    for k in 0..3 {
                        c[k] = (c[k] + err_cur[x + 1][k] * strength).clamp(0.0, 1.0);
                    }
                }
                Dither::Ordered => {
                    let t = (BAYER4[y % 4][x % 4] + 0.5) / 16.0 - 0.5;
                    for v in &mut c {
                        *v = (*v + t * spread * strength * 2.0).clamp(0.0, 1.0);
                    }
                }
            }
            let q = pal[index.nearest(c)];
            out.px[y * w + x] = [q[0], q[1], q[2], 1.0];
            for k in 0..3 {
                let d = (p[k] - q[k]) as f64;
                sq += d * d;
            }
            n += 3;
            if dither == Dither::FloydSteinberg {
                let e = [c[0] - q[0], c[1] - q[1], c[2] - q[2]];
                let (fwd, back): (isize, isize) = if serp { (-1, 1) } else { (1, -1) };
                let xi = x as isize + 1;
                for k in 0..3 {
                    err_cur[(xi + fwd) as usize][k] += e[k] * 7.0 / 16.0;
                    err_next[(xi + back) as usize][k] += e[k] * 3.0 / 16.0;
                    err_next[xi as usize][k] += e[k] * 5.0 / 16.0;
                    err_next[(xi + fwd) as usize][k] += e[k] / 16.0;
                }
            }
        }
        std::mem::swap(&mut err_cur, &mut err_next);
        err_next.iter_mut().for_each(|e| *e = [0.0; 3]);
    }
    let mse = if n > 0 { sq / n as f64 } else { 0.0 };
    let psnr = if mse > 0.0 {
        10.0 * (1.0 / mse).log10()
    } else {
        f64::INFINITY
    };
    (
        out,
        RemapStats {
            colors: pal.len(),
            mse,
            psnr_db: psnr,
        },
    )
}

#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub opaque_pixels: usize,
    pub off_palette: usize,
    pub unique_off_palette: Vec<String>,
    pub first_offender: Option<(u32, u32)>,
    pub ok: bool,
}

/// Every opaque pixel must match a palette entry within `tolerance` (0..255 units).
pub fn check(img: &ImageF, pal: &[Rgb], tolerance: u8, alpha_cutoff: f32) -> CheckReport {
    let pal8: Vec<[u8; 3]> = pal.iter().map(|c| c.map(crate::common::to_u8)).collect();
    let mut r = CheckReport {
        opaque_pixels: 0,
        off_palette: 0,
        unique_off_palette: Vec::new(),
        first_offender: None,
        ok: true,
    };
    for (i, p) in img.px.iter().enumerate() {
        if p[3] <= alpha_cutoff {
            continue;
        }
        r.opaque_pixels += 1;
        let c = [p[0], p[1], p[2]].map(crate::common::to_u8);
        let hit = pal8
            .iter()
            .any(|q| (0..3).all(|k| c[k].abs_diff(q[k]) <= tolerance));
        if !hit {
            r.off_palette += 1;
            if r.first_offender.is_none() {
                r.first_offender = Some((
                    (i % img.width as usize) as u32,
                    (i / img.width as usize) as u32,
                ));
            }
            let hx = to_hex([p[0], p[1], p[2]]);
            if r.unique_off_palette.len() < 16 && !r.unique_off_palette.contains(&hx) {
                r.unique_off_palette.push(hx);
            }
        }
    }
    r.ok = r.off_palette == 0;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient() -> ImageF {
        let mut img = ImageF::new(32, 8);
        for y in 0..8 {
            for x in 0..32 {
                img.set(x, y, [x as f32 / 31.0, y as f32 / 7.0, 0.5, 1.0]);
            }
        }
        img
    }

    #[test]
    fn median_cut_respects_k_and_reduces_error() {
        let img = gradient();
        let p4 = median_cut(&img, 4, 0.0);
        let p16 = median_cut(&img, 16, 0.0);
        assert!(p4.len() <= 4 && p16.len() <= 16 && p16.len() > 8);
        let (_, s4) = remap(&img, &p4, Dither::None, 1.0, 0.0);
        let (_, s16) = remap(&img, &p16, Dither::None, 1.0, 0.0);
        assert!(s16.mse < s4.mse);
    }

    #[test]
    fn dithered_output_only_uses_palette_and_preserves_mean() {
        let img = gradient();
        let pal = vec![
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 0.5],
            [0.0, 1.0, 0.5],
        ];
        for d in [Dither::FloydSteinberg, Dither::Ordered] {
            let (out, _) = remap(&img, &pal, d, 1.0, 0.0);
            assert!(check(&out, &pal, 0, 0.0).ok);
        }
        let (fs, _) = remap(&img, &pal, Dither::FloydSteinberg, 1.0, 0.0);
        let mean_in: f32 = img.px.iter().map(|p| p[0]).sum::<f32>() / 256.0;
        let mean_out: f32 = fs.px.iter().map(|p| p[0]).sum::<f32>() / 256.0;
        assert!((mean_in - mean_out).abs() < 0.08, "{mean_in} {mean_out}");
    }

    /// The original all-f32 median cut, kept as the reference.
    fn median_cut_reference(img: &ImageF, k: usize, alpha_cutoff: f32) -> Vec<Rgb> {
        let mut colors: Vec<Rgb> = img
            .px
            .iter()
            .filter(|p| p[3] > alpha_cutoff)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        if colors.is_empty() {
            return vec![[0.0; 3]];
        }
        let mut boxes: Vec<(usize, usize)> = vec![(0, colors.len())];
        let range_of = |c: &[Rgb]| -> (usize, f32) {
            let mut lo = [f32::MAX; 3];
            let mut hi = [f32::MIN; 3];
            for p in c {
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
            (0..3)
                .map(|i| (i, hi[i] - lo[i]))
                .fold((0, -1.0), |a, b| if b.1 > a.1 { b } else { a })
        };
        while boxes.len() < k {
            let mut best: Option<(usize, usize, f32)> = None;
            for (bi, &(s, e)) in boxes.iter().enumerate() {
                if e - s < 2 {
                    continue;
                }
                let (ch, r) = range_of(&colors[s..e]);
                let score = r * ((e - s) as f32).sqrt();
                if r > 0.0 && best.is_none_or(|b| score > b.2) {
                    best = Some((bi, ch, score));
                }
            }
            let Some((bi, ch, _)) = best else { break };
            let (s, e) = boxes[bi];
            colors[s..e].sort_by(|a, b| a[ch].total_cmp(&b[ch]));
            let m = s + (e - s) / 2;
            boxes[bi] = (s, m);
            boxes.push((m, e));
        }
        let mut pal = box_means(&colors, &boxes, |p, i| p[i]);
        pal.sort_by(|a, b| {
            crate::common::luma(a[0], a[1], a[2]).total_cmp(&crate::common::luma(b[0], b[1], b[2]))
        });
        pal.dedup_by(|a, b| to_hex(*a) == to_hex(*b));
        pal
    }

    fn noisy(w: u32, h: u32, levels: bool, seed: u64) -> ImageF {
        let mut rng = crate::common::Rng::new(seed);
        let mut img = ImageF::new(w, h);
        for p in &mut img.px {
            for c in p.iter_mut() {
                // Few distinct values so the sorts see many ties.
                let v = (rng.below(24) * 11) as f32;
                *c = if levels { v / 255.0 } else { v / 263.0 };
            }
        }
        img
    }

    #[test]
    fn fast_median_cut_matches_reference() {
        for (levels, seed) in [(true, 1), (true, 2), (false, 3), (false, 4)] {
            let img = noisy(61, 47, levels, seed);
            for k in [2, 7, 16, 64] {
                let a = median_cut(&img, k, 0.3);
                let b = median_cut_reference(&img, k, 0.3);
                let bits = |p: &[Rgb]| p.iter().map(|c| c.map(f32::to_bits)).collect::<Vec<_>>();
                assert_eq!(bits(&a), bits(&b), "levels {levels} k {k}");
            }
        }
    }

    #[test]
    fn radix_sort_matches_stable_sort() {
        let mut rng = crate::common::Rng::new(5);
        let specials = [0.0f32, -0.0, 1.0, -1.0, f32::MAX, f32::MIN, 1e-40, -1e-40];
        let mut c: Vec<Rgb> = (0..5000)
            .map(|i| {
                let v = if i % 7 == 0 {
                    specials[rng.below(8) as usize]
                } else {
                    (rng.below(50) as f32 - 25.0) * 0.37
                };
                [v, i as f32, rng.next_f32()]
            })
            .collect();
        let mut expect = c.clone();
        expect.sort_by(|a, b| a[0].total_cmp(&b[0]));
        stable_sort_by_channel(&mut c, 0, &mut Vec::new());
        let bits = |p: &[Rgb]| p.iter().map(|c| c.map(f32::to_bits)).collect::<Vec<_>>();
        assert_eq!(bits(&c), bits(&expect));
    }

    #[test]
    fn nearest_index_matches_linear_scan() {
        let mut rng = crate::common::Rng::new(11);
        for n in [1usize, 2, 5, 16, 64, 200] {
            let mut pal: Vec<Rgb> = (0..n)
                .map(|_| [rng.next_f32(), rng.next_f32(), rng.next_f32()])
                .collect();
            if n > 4 {
                // Exact duplicates and equidistant entries exercise ties.
                pal[3] = pal[1];
            }
            let mut idx = NearestIndex::new(&pal);
            for i in 0..4000 {
                let c = if i % 97 == 0 {
                    pal[rng.below(n as u64) as usize]
                } else if i % 13 == 0 {
                    [rng.below(3) as f32 * 0.5, 1.0, 0.0]
                } else {
                    [rng.next_f32(), rng.next_f32(), rng.next_f32()]
                };
                assert_eq!(idx.nearest(c), nearest(&pal, c), "n {n} c {c:?}");
            }
        }
    }

    #[test]
    fn hex_and_check() {
        assert_eq!(to_hex(parse_hex("#ff8000").unwrap()), "#ff8000");
        let mut img = ImageF::new(2, 1);
        img.px = vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
        let r = check(&img, &[[1.0, 0.0, 0.0]], 2, 0.0);
        assert!(!r.ok);
        assert_eq!(r.unique_off_palette, vec!["#0000ff".to_string()]);
    }
}
