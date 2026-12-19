//! Livery/decal atlas builder.
//!
//! * Deterministic skyline bottom-left packing (sorted by height, width, name)
//!   so the same inputs always produce byte-identical atlases.
//! * Padding is extruded from edge pixels and raised to `2^(mips-1)` so
//!   mip levels never bleed neighbouring decals into each other.
//! * Fails early with clear diagnostics for oversized entries or overflow.

pub mod skyline;

use anyhow::{Context, Result};
use image::{Rgba, RgbaImage};
use rc_core::diag::Diagnostic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct AtlasConfig {
    pub name: String,
    pub output_dir: PathBuf,
    /// Page width/height limit in pixels.
    pub max_size: u32,
    pub max_pages: usize,
    pub padding: u32,
    /// Mip levels the runtime will sample (raises effective padding).
    pub mip_levels: u32,
    /// Write mip chain PNGs alongside each page.
    pub write_mips: bool,
    pub power_of_two: bool,
    /// Any single entry larger than this (either side) is rejected.
    pub max_entry_size: u32,
    pub extrude: bool,
    #[serde(rename = "inputs")]
    pub inputs: Vec<InputDir>,
    pub swatches: Vec<Swatch>,
}

impl Default for AtlasConfig {
    fn default() -> Self {
        AtlasConfig {
            name: "atlas".into(),
            output_dir: "out/atlas".into(),
            max_size: 2048,
            max_pages: 1,
            padding: 2,
            mip_levels: 1,
            write_mips: false,
            power_of_two: true,
            max_entry_size: 1024,
            extrude: true,
            inputs: vec![],
            swatches: vec![],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputDir {
    pub dir: PathBuf,
    /// Prefix for entry names (e.g. "decal/").
    #[serde(default)]
    pub prefix: String,
}

/// A generated solid paint swatch (no source file needed).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Swatch {
    pub name: String,
    /// "#RRGGBB" or "#RRGGBBAA".
    pub color: String,
    #[serde(default = "default_swatch")]
    pub size: u32,
}

fn default_swatch() -> u32 {
    16
}

pub struct Entry {
    pub name: String,
    pub image: RgbaImage,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EntryMeta {
    pub page: usize,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// Normalized [u0, v0, u1, v1], v down (top-left origin).
    pub uv: [f32; 4],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PageMeta {
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub mips: Vec<String>,
    pub fill_ratio: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AtlasMeta {
    pub name: String,
    pub padding: u32,
    pub pages: Vec<PageMeta>,
    pub entries: BTreeMap<String, EntryMeta>,
}

pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let h = s.strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

pub fn load_entries(cfg: &AtlasConfig, base: &Path) -> Result<(Vec<Entry>, Vec<Diagnostic>)> {
    let mut entries = Vec::new();
    let mut diags = Vec::new();
    for input in &cfg.inputs {
        let dir = base.join(&input.dir);
        for e in walkdir::WalkDir::new(&dir).sort_by_file_name() {
            let e = e.with_context(|| format!("scanning {}", dir.display()))?;
            let is_png = e
                .path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("png"));
            if !e.file_type().is_file() || !is_png {
                continue;
            }
            let rel = e.path().strip_prefix(&dir)?.with_extension("");
            let name = format!(
                "{}{}",
                input.prefix,
                rel.to_string_lossy().replace('\\', "/")
            );
            match image::open(e.path()) {
                Ok(img) => entries.push(Entry {
                    name,
                    image: img.to_rgba8(),
                }),
                Err(err) => diags.push(
                    Diagnostic::error("A001", format!("cannot decode: {err}"))
                        .at(e.path().display().to_string()),
                ),
            }
        }
    }
    for s in &cfg.swatches {
        match parse_color(&s.color) {
            Some(c) => entries.push(Entry {
                name: s.name.clone(),
                image: RgbaImage::from_pixel(s.size, s.size, Rgba(c)),
            }),
            None => diags.push(
                Diagnostic::error("A002", format!("bad color '{}'", s.color))
                    .at(format!("swatch {}", s.name)),
            ),
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in &entries {
        if !seen.insert(e.name.clone()) {
            diags.push(Diagnostic::error("A003", "duplicate entry name").at(&e.name));
        }
    }
    Ok((entries, diags))
}

pub fn effective_padding(cfg: &AtlasConfig) -> u32 {
    let mip_pad = if cfg.mip_levels > 1 {
        1u32 << (cfg.mip_levels - 1).min(8)
    } else {
        0
    };
    cfg.padding.max(mip_pad)
}

pub struct Built {
    pub pages: Vec<RgbaImage>,
    pub meta: AtlasMeta,
}

/// Packs entries into pages. Returns diagnostics instead of panicking on overflow.
pub fn build(
    cfg: &AtlasConfig,
    mut entries: Vec<Entry>,
) -> std::result::Result<(Built, Vec<Diagnostic>), Vec<Diagnostic>> {
    let pad = effective_padding(cfg);
    let mut diags = Vec::new();
    if pad > cfg.padding {
        diags.push(Diagnostic::info(
            "A010",
            format!(
                "padding raised {} → {pad} px for {} mip levels",
                cfg.padding, cfg.mip_levels
            ),
        ));
    }
    let mut errors = Vec::new();
    for e in &entries {
        let (w, h) = e.image.dimensions();
        if w > cfg.max_entry_size || h > cfg.max_entry_size {
            errors.push(
                Diagnostic::error(
                    "A020",
                    format!("{w}x{h} exceeds max_entry_size {}", cfg.max_entry_size),
                )
                .at(&e.name)
                .hint("downscale the source or raise max_entry_size"),
            );
        } else if w + 2 * pad > cfg.max_size || h + 2 * pad > cfg.max_size {
            errors.push(
                Diagnostic::error(
                    "A021",
                    format!("{w}x{h} plus padding cannot fit a {} px page", cfg.max_size),
                )
                .at(&e.name),
            );
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    entries.sort_by(|a, b| {
        b.image
            .height()
            .cmp(&a.image.height())
            .then(b.image.width().cmp(&a.image.width()))
            .then(a.name.cmp(&b.name))
    });

    let mut pages: Vec<skyline::Skyline> = Vec::new();
    let mut placed: Vec<(usize, u32, u32)> = Vec::with_capacity(entries.len());
    let mut overflow = Vec::new();
    for e in &entries {
        let (rw, rh) = (e.image.width() + 2 * pad, e.image.height() + 2 * pad);
        let mut spot = None;
        for (pi, page) in pages.iter_mut().enumerate() {
            if let Some((x, y)) = page.insert(rw, rh) {
                spot = Some((pi, x, y));
                break;
            }
        }
        if spot.is_none() && pages.len() < cfg.max_pages {
            let mut page = skyline::Skyline::new(cfg.max_size, cfg.max_size);
            if let Some((x, y)) = page.insert(rw, rh) {
                spot = Some((pages.len(), x, y));
            }
            pages.push(page);
        }
        match spot {
            Some(s) => placed.push(s),
            None => {
                overflow.push(e.name.clone());
                placed.push((usize::MAX, 0, 0));
            }
        }
    }
    if !overflow.is_empty() {
        let used: u64 = entries
            .iter()
            .map(|e| ((e.image.width() + 2 * pad) * (e.image.height() + 2 * pad)) as u64)
            .sum();
        let cap = cfg.max_pages as u64 * cfg.max_size as u64 * cfg.max_size as u64;
        return Err(vec![Diagnostic::error(
            "A030",
            format!(
                "{} entr{} did not fit in {} page(s) of {}px (needs ≥{:.0}% of capacity): {}",
                overflow.len(),
                if overflow.len() == 1 { "y" } else { "ies" },
                cfg.max_pages,
                cfg.max_size,
                used as f64 / cap as f64 * 100.0,
                overflow.join(", ")
            ),
        )
        .hint("raise max_pages or max_size, or shrink the largest decals")]);
    }

    // Shrink pages to the used area (optionally power-of-two).
    let mut dims: Vec<(u32, u32)> = pages.iter().map(|p| p.used_extent()).collect();
    for d in &mut dims {
        if cfg.power_of_two {
            d.0 = d.0.next_power_of_two().min(cfg.max_size);
            d.1 = d.1.next_power_of_two().min(cfg.max_size);
        }
    }
    let mut images: Vec<RgbaImage> = dims.iter().map(|&(w, h)| RgbaImage::new(w, h)).collect();
    let mut meta_entries = BTreeMap::new();
    let mut used_px = vec![0u64; images.len()];
    for (e, &(pi, x, y)) in entries.iter().zip(&placed) {
        let (w, h) = e.image.dimensions();
        let (ix, iy) = (x + pad, y + pad);
        let img = &mut images[pi];
        image::imageops::replace(img, &e.image, ix as i64, iy as i64);
        if cfg.extrude && pad > 0 {
            extrude(img, &e.image, ix, iy, pad);
        }
        used_px[pi] += (w * h) as u64;
        let (pw, ph) = (dims[pi].0 as f32, dims[pi].1 as f32);
        meta_entries.insert(
            e.name.clone(),
            EntryMeta {
                page: pi,
                x: ix,
                y: iy,
                w,
                h,
                uv: [
                    ix as f32 / pw,
                    iy as f32 / ph,
                    (ix + w) as f32 / pw,
                    (iy + h) as f32 / ph,
                ],
            },
        );
    }
    let page_meta = dims
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| PageMeta {
            file: format!("{}_{i}.png", cfg.name),
            width: w,
            height: h,
            mips: vec![],
            fill_ratio: used_px[i] as f32 / (w as f32 * h as f32),
        })
        .collect();
    Ok((
        Built {
            pages: images,
            meta: AtlasMeta {
                name: cfg.name.clone(),
                padding: pad,
                pages: page_meta,
                entries: meta_entries,
            },
        },
        diags,
    ))
}

/// Copies edge pixels outward into the padding ring.
fn extrude(dst: &mut RgbaImage, src: &RgbaImage, x: u32, y: u32, pad: u32) {
    let (w, h) = src.dimensions();
    let (dw, dh) = dst.dimensions();
    for p in 1..=pad {
        for i in 0..w {
            if y >= p {
                dst.put_pixel(x + i, y - p, *src.get_pixel(i, 0));
            }
            if y + h - 1 + p < dh {
                dst.put_pixel(x + i, y + h - 1 + p, *src.get_pixel(i, h - 1));
            }
        }
        for j in 0..h {
            if x >= p {
                dst.put_pixel(x - p, y + j, *src.get_pixel(0, j));
            }
            if x + w - 1 + p < dw {
                dst.put_pixel(x + w - 1 + p, y + j, *src.get_pixel(w - 1, j));
            }
        }
    }
    // Corners.
    for py in 1..=pad {
        for px in 1..=pad {
            let corners = [
                (x.checked_sub(px), y.checked_sub(py), (0, 0)),
                (Some(x + w - 1 + px), y.checked_sub(py), (w - 1, 0)),
                (x.checked_sub(px), Some(y + h - 1 + py), (0, h - 1)),
                (Some(x + w - 1 + px), Some(y + h - 1 + py), (w - 1, h - 1)),
            ];
            for (cx, cy, (sx, sy)) in corners {
                if let (Some(cx), Some(cy)) = (cx, cy) {
                    if cx < dw && cy < dh {
                        dst.put_pixel(cx, cy, *src.get_pixel(sx, sy));
                    }
                }
            }
        }
    }
}

pub fn write(cfg: &AtlasConfig, built: &mut Built, out_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    for (i, img) in built.pages.iter().enumerate() {
        let page = &mut built.meta.pages[i];
        img.save(out_dir.join(&page.file))
            .with_context(|| format!("writing {}", page.file))?;
        if cfg.write_mips {
            let mut level = img.clone();
            for m in 1..cfg.mip_levels.max(1) {
                let (w, h) = level.dimensions();
                if w == 1 && h == 1 {
                    break;
                }
                level = image::imageops::resize(
                    &level,
                    (w / 2).max(1),
                    (h / 2).max(1),
                    image::imageops::FilterType::Triangle,
                );
                let f = format!("{}_{i}_mip{m}.png", cfg.name);
                level.save(out_dir.join(&f))?;
                page.mips.push(f);
            }
        }
    }
    let meta_path = out_dir.join(format!("{}.json", cfg.name));
    std::fs::write(&meta_path, serde_json::to_string_pretty(&built.meta)?)?;
    Ok(meta_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, w: u32, h: u32) -> Entry {
        Entry {
            name: name.into(),
            image: RgbaImage::from_pixel(w, h, Rgba([255, 0, 0, 255])),
        }
    }

    #[test]
    fn packs_without_overlap_and_deterministically() {
        let cfg = AtlasConfig {
            max_size: 256,
            padding: 2,
            ..AtlasConfig::default()
        };
        let make = || {
            (0..20)
                .map(|i| entry(&format!("e{i}"), 10 + (i * 7) % 40, 8 + (i * 5) % 30))
                .collect::<Vec<_>>()
        };
        let (a, _) = build(&cfg, make()).ok().unwrap();
        let (b, _) = build(&cfg, make()).ok().unwrap();
        assert_eq!(a.meta, b.meta);
        let rects: Vec<&EntryMeta> = a.meta.entries.values().collect();
        for (i, r) in rects.iter().enumerate() {
            for s in &rects[i + 1..] {
                let sep = r.x + r.w + 2 <= s.x
                    || s.x + s.w + 2 <= r.x
                    || r.y + r.h + 2 <= s.y
                    || s.y + s.h + 2 <= r.y;
                assert!(sep, "{r:?} overlaps {s:?} (incl. padding)");
            }
        }
    }

    #[test]
    fn reports_overflow_and_oversize() {
        let cfg = AtlasConfig {
            max_size: 64,
            max_entry_size: 48,
            ..AtlasConfig::default()
        };
        let err = build(&cfg, vec![entry("big", 50, 10)]).err().unwrap();
        assert_eq!(err[0].code, "A020");
        let err = build(
            &cfg,
            (0..10).map(|i| entry(&format!("t{i}"), 30, 30)).collect(),
        )
        .err()
        .unwrap();
        assert_eq!(err[0].code, "A030");
    }

    #[test]
    fn mip_padding() {
        let cfg = AtlasConfig {
            padding: 1,
            mip_levels: 4,
            ..AtlasConfig::default()
        };
        assert_eq!(effective_padding(&cfg), 8);
    }
}
