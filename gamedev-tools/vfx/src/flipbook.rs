//! Flipbook (sub-UV sheet) packing, frame-blend metadata and validation.

use crate::error::{Result, VfxError};
use image::RgbaImage;
use serde::{Deserialize, Serialize};

/// Grid layout of a packed sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub cols: u32,
    pub rows: u32,
    pub frame_w: u32,
    pub frame_h: u32,
    /// Edge-extruded gutter around each frame, in pixels.
    pub pad: u32,
    pub count: u32,
    pub sheet_w: u32,
    pub sheet_h: u32,
}

impl Layout {
    /// Layout for `count` frames of `fw x fh` in `cols` columns.
    pub fn new(count: u32, cols: u32, fw: u32, fh: u32, pad: u32) -> Result<Self> {
        if count == 0 || cols == 0 || fw == 0 || fh == 0 {
            return Err(VfxError::Invalid(
                "flipbook needs >=1 frame, >=1 column and non-empty frames".into(),
            ));
        }
        let rows = count.div_ceil(cols);
        Ok(Self {
            cols,
            rows,
            frame_w: fw,
            frame_h: fh,
            pad,
            count,
            sheet_w: cols * (fw + 2 * pad),
            sheet_h: rows * (fh + 2 * pad),
        })
    }

    /// Top-left pixel of frame `i`'s inner (unpadded) area.
    pub fn origin(&self, i: u32) -> (u32, u32) {
        let (c, r) = (i % self.cols, i / self.cols);
        (
            c * (self.frame_w + 2 * self.pad) + self.pad,
            r * (self.frame_h + 2 * self.pad) + self.pad,
        )
    }

    /// Normalised UV rectangle `[u0, v0, u1, v1]` of frame `i`.
    pub fn uv_rect(&self, i: u32) -> [f32; 4] {
        let (x, y) = self.origin(i);
        let (w, h) = (self.sheet_w as f32, self.sheet_h as f32);
        [
            x as f32 / w,
            y as f32 / h,
            (x + self.frame_w) as f32 / w,
            (y + self.frame_h) as f32 / h,
        ]
    }
}

/// Pack equally sized frames into a sheet with edge extrusion (prevents
/// bilinear/mip bleeding between neighbouring frames).
pub fn pack(frames: &[RgbaImage], cols: u32, pad: u32) -> Result<(RgbaImage, Layout)> {
    let first = frames
        .first()
        .ok_or_else(|| VfxError::Invalid("no frames to pack".into()))?;
    let (fw, fh) = first.dimensions();
    if let Some((i, f)) = frames
        .iter()
        .enumerate()
        .find(|(_, f)| f.dimensions() != (fw, fh))
    {
        return Err(VfxError::Invalid(format!(
            "frame {i} is {:?}, expected {:?}",
            f.dimensions(),
            (fw, fh)
        )));
    }
    let layout = Layout::new(frames.len() as u32, cols, fw, fh, pad)?;
    let mut sheet = RgbaImage::new(layout.sheet_w, layout.sheet_h);
    let stride = layout.sheet_w as usize * 4;
    let (fw_u, pad_u) = (fw as usize, pad as usize);
    let buf: &mut [u8] = &mut sheet;
    for (i, f) in frames.iter().enumerate() {
        let (ox, oy) = layout.origin(i as u32);
        let src: &[u8] = f.as_raw();
        for y in 0..(fh + 2 * pad) {
            let sy = (y as i64 - pad as i64).clamp(0, fh as i64 - 1) as usize;
            let srow = &src[sy * fw_u * 4..(sy + 1) * fw_u * 4];
            let dy = (oy - pad + y) as usize;
            let dstart = dy * stride + (ox as usize - pad_u) * 4;
            let drow = &mut buf[dstart..dstart + (fw_u + 2 * pad_u) * 4];
            let (left, rest) = drow.split_at_mut(pad_u * 4);
            let (mid, right) = rest.split_at_mut(fw_u * 4);
            mid.copy_from_slice(srow);
            for px in left.chunks_exact_mut(4) {
                px.copy_from_slice(&srow[..4]);
            }
            for px in right.chunks_exact_mut(4) {
                px.copy_from_slice(&srow[srow.len() - 4..]);
            }
        }
    }
    Ok((sheet, layout))
}

/// One frame-blend sample: show `a` and `b` mixed by `t`.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct BlendSample {
    pub time: f32,
    pub a: u32,
    pub b: u32,
    pub t: f32,
}

/// Frame-blend table for one playback cycle sampled at `rate` Hz.
pub fn blend_table(count: u32, fps: f32, rate: f32, looping: bool) -> Vec<BlendSample> {
    let cycle = count as f32 / fps;
    let n = (cycle * rate).round().max(1.0) as u32;
    (0..n)
        .map(|k| {
            let time = k as f32 / rate;
            let f = time * fps;
            let fa = f.floor();
            let a = (fa as u32).min(count - 1);
            let b = if looping {
                (a + 1) % count
            } else {
                (a + 1).min(count - 1)
            };
            BlendSample {
                time,
                a,
                b,
                t: if a == b { 0.0 } else { f - fa },
            }
        })
        .collect()
}

/// Fraction of frame `i`'s pixels with alpha > 0.
pub fn coverage(sheet: &RgbaImage, l: &Layout, i: u32) -> f32 {
    let (ox, oy) = l.origin(i);
    let mut lit = 0u32;
    for y in oy..oy + l.frame_h {
        for x in ox..ox + l.frame_w {
            lit += (sheet.get_pixel(x, y)[3] > 0) as u32;
        }
    }
    lit as f32 / (l.frame_w * l.frame_h) as f32
}

/// Mean absolute RGBA difference between frames `i` and `j`, in `[0,1]`.
pub fn frame_diff(sheet: &RgbaImage, l: &Layout, i: u32, j: u32) -> f32 {
    let (ax, ay) = l.origin(i);
    let (bx, by) = l.origin(j);
    let stride = l.sheet_w as usize * 4;
    let raw = sheet.as_raw();
    let w = l.frame_w as usize * 4;
    let mut sum = 0u64;
    for y in 0..l.frame_h as usize {
        let ra = &raw[(ay as usize + y) * stride + ax as usize * 4..][..w];
        let rb = &raw[(by as usize + y) * stride + bx as usize * 4..][..w];
        sum += ra
            .iter()
            .zip(rb)
            .map(|(&p, &q)| p.abs_diff(q) as u64)
            .sum::<u64>();
    }
    sum as f32 / (w as f32 * l.frame_h as f32 * 255.0)
}

fn default_pop() -> f32 {
    0.25
}

/// Declared flipbook properties to validate a sheet against.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlipbookDef {
    pub rows: u32,
    pub cols: u32,
    pub frames: u32,
    pub fps: f32,
    #[serde(default)]
    pub pad: u32,
    #[serde(default)]
    pub frame_size: Option<[u32; 2]>,
    #[serde(default)]
    pub looping: bool,
    /// Max allowed mean frame-to-frame difference before a "pop" error.
    #[serde(default = "default_pop")]
    pub max_pop: f32,
    #[serde(default)]
    pub require_pow2: bool,
}

/// A validation finding.
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub error: bool,
    pub message: String,
}

/// Validate `sheet` against `def`; returns the derived layout if the grid is
/// consistent, plus all findings.
pub fn validate(sheet: &RgbaImage, def: &FlipbookDef) -> (Option<Layout>, Vec<Issue>) {
    let mut out = Vec::new();
    let mut err = |e: bool, m: String| {
        out.push(Issue {
            error: e,
            message: m,
        })
    };
    let (sw, sh) = sheet.dimensions();
    if def.rows == 0 || def.cols == 0 || def.frames == 0 || def.fps <= 0.0 {
        err(true, "rows, cols, frames and fps must be > 0".into());
        return (None, out);
    }
    if def.frames > def.rows * def.cols {
        err(
            true,
            format!(
                "{} frames do not fit in {}x{} grid",
                def.frames, def.cols, def.rows
            ),
        );
    } else if def.frames <= (def.rows - 1) * def.cols {
        err(
            false,
            format!(
                "last row unused: {} frames in {} rows",
                def.frames, def.rows
            ),
        );
    }
    if sw % def.cols != 0 || sh % def.rows != 0 {
        err(
            true,
            format!(
                "sheet {sw}x{sh} not divisible into {}x{} cells",
                def.cols, def.rows
            ),
        );
        return (None, out);
    }
    let (cw, ch) = (sw / def.cols, sh / def.rows);
    if cw <= 2 * def.pad || ch <= 2 * def.pad {
        err(
            true,
            format!(
                "padding {} leaves no frame area in {cw}x{ch} cells",
                def.pad
            ),
        );
        return (None, out);
    }
    let (fw, fh) = (cw - 2 * def.pad, ch - 2 * def.pad);
    if let Some([w, h]) = def.frame_size {
        if (w, h) != (fw, fh) {
            err(
                true,
                format!("frame size {fw}x{fh} differs from declared {w}x{h}"),
            );
        }
    }
    if !(sw.is_power_of_two() && sh.is_power_of_two()) {
        err(
            def.require_pow2,
            format!("sheet {sw}x{sh} is not power-of-two"),
        );
    }
    let layout = Layout {
        cols: def.cols,
        rows: def.rows,
        frame_w: fw,
        frame_h: fh,
        pad: def.pad,
        count: def.frames.min(def.rows * def.cols),
        sheet_w: sw,
        sheet_h: sh,
    };
    for i in 0..def.rows * def.cols {
        let cov = coverage(sheet, &layout, i);
        if i < layout.count && cov == 0.0 {
            err(true, format!("declared frame {i} is empty"));
        } else if i >= layout.count && cov > 0.0 {
            err(
                false,
                format!("cell {i} beyond declared frames has content"),
            );
        }
    }
    for i in 1..layout.count {
        let d = frame_diff(sheet, &layout, i - 1, i);
        if d > def.max_pop {
            err(
                true,
                format!(
                    "pop between frames {} and {i}: diff {d:.3} > {}",
                    i - 1,
                    def.max_pop
                ),
            );
        }
    }
    if def.looping && layout.count > 1 {
        let d = frame_diff(sheet, &layout, layout.count - 1, 0);
        if d > def.max_pop {
            err(
                true,
                format!("loop seam pop (last->first): diff {d:.3} > {}", def.max_pop),
            );
        }
    }
    (Some(layout), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: u8) -> RgbaImage {
        RgbaImage::from_fn(4, 3, |x, _| image::Rgba([v, x as u8 * 10, 0, 255]))
    }

    #[test]
    fn pack_extrudes_edges_and_uvs() {
        let frames = vec![frame(10), frame(20), frame(30)];
        let (sheet, l) = pack(&frames, 2, 1).unwrap();
        assert_eq!((l.rows, l.sheet_w, l.sheet_h), (2, 12, 10));
        // Gutter pixel left of frame 1 equals that frame's first column.
        let (ox, oy) = l.origin(1);
        assert_eq!(
            sheet.get_pixel(ox - 1, oy - 1),
            &image::Rgba([20, 0, 0, 255])
        );
        assert_eq!(sheet.get_pixel(ox + 4, oy), &image::Rgba([20, 30, 0, 255]));
        let uv = l.uv_rect(0);
        assert!((uv[0] - 1.0 / 12.0).abs() < 1e-6 && (uv[3] - 4.0 / 10.0).abs() < 1e-6);
        assert!(pack(&[frame(1), RgbaImage::new(2, 2)], 2, 0).is_err());
    }

    #[test]
    fn blend_table_wraps_when_looping() {
        let t = blend_table(4, 8.0, 16.0, true);
        assert_eq!(t.len(), 8);
        assert_eq!((t[7].a, t[7].b), (3, 0));
        assert!((t[1].t - 0.5).abs() < 1e-6);
        let c = blend_table(4, 8.0, 16.0, false);
        assert_eq!((c[7].a, c[7].b, c[7].t), (3, 3, 0.0));
    }

    #[test]
    fn validate_catches_grid_mismatch_and_pops() {
        let frames = vec![frame(0), frame(10), frame(250)];
        let (sheet, _) = pack(&frames, 3, 0).unwrap();
        let ok = FlipbookDef {
            rows: 1,
            cols: 3,
            frames: 3,
            fps: 10.0,
            pad: 0,
            frame_size: Some([4, 3]),
            looping: false,
            max_pop: 0.5,
            require_pow2: false,
        };
        let (l, issues) = validate(&sheet, &ok);
        assert!(l.is_some() && issues.iter().all(|i| !i.error), "{issues:?}");
        let pop = FlipbookDef {
            max_pop: 0.1,
            ..ok.clone()
        };
        assert!(validate(&sheet, &pop)
            .1
            .iter()
            .any(|i| i.error && i.message.contains("pop")));
        let bad = FlipbookDef {
            rows: 2,
            cols: 2,
            frames: 5,
            ..ok
        };
        assert!(validate(&sheet, &bad).1.iter().any(|i| i.error));
    }
}
