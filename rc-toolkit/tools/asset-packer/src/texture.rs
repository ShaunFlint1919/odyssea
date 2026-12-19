//! Texture optimization: power-of-two resize, opaque-alpha stripping, box
//! mip chain, DEFLATE. Output `.rctx`:
//! `RCTX | v1 | w u32 | h u32 | channels u8 | mips u8 | raw_len u32 | deflate(levels...) | crc32`.

use crate::{Stats, TextureSettings};
use anyhow::{Context, Result};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, RgbaImage};
use std::path::Path;

fn pot_floor(v: u32) -> u32 {
    if v == 0 {
        1
    } else {
        1 << (31 - v.leading_zeros())
    }
}

/// Largest power-of-two size ≤ max_size that keeps the aspect ratio's POT form.
pub fn target_size(w: u32, h: u32, max_size: u32) -> (u32, u32) {
    let (mut tw, mut th) = (pot_floor(w), pot_floor(h));
    let cap = pot_floor(max_size.max(1));
    while tw > cap || th > cap {
        tw = (tw / 2).max(1);
        th = (th / 2).max(1);
    }
    (tw, th)
}

pub fn process(path: &Path, s: &TextureSettings) -> Result<(Vec<u8>, Stats)> {
    let source_bytes = std::fs::metadata(path)?.len();
    let img: DynamicImage =
        image::open(path).with_context(|| format!("decoding {}", path.display()))?;
    let (w, h) = img.dimensions();
    let (tw, th) = target_size(w, h, s.max_size);
    let mut level: RgbaImage = if (tw, th) == (w, h) {
        img.to_rgba8()
    } else {
        img.resize_exact(tw, th, FilterType::Triangle).to_rgba8()
    };
    let opaque = s.strip_opaque_alpha && level.pixels().all(|p| p.0[3] == 255);
    let channels: u8 = if opaque { 3 } else { 4 };

    let mut raw = Vec::with_capacity((tw * th * channels as u32) as usize * 4 / 3 + 16);
    let mut mips = 0u8;
    loop {
        mips += 1;
        if opaque {
            raw.extend(level.pixels().flat_map(|p| [p.0[0], p.0[1], p.0[2]]));
        } else {
            raw.extend_from_slice(level.as_raw());
        }
        let (lw, lh) = level.dimensions();
        if !s.mips || (lw == 1 && lh == 1) {
            break;
        }
        level = image::imageops::resize(
            &level,
            (lw / 2).max(1),
            (lh / 2).max(1),
            FilterType::Triangle,
        );
    }
    let mut enc = flate2::write::DeflateEncoder::new(
        Vec::new(),
        flate2::Compression::new(s.compression_level.min(9)),
    );
    std::io::Write::write_all(&mut enc, &raw)?;
    let compressed = enc.finish()?;
    let mut wr = rc_core::binio::Writer::header(b"RCTX", 1);
    wr.u32(tw);
    wr.u32(th);
    wr.u8(channels);
    wr.u8(mips);
    wr.u32(raw.len() as u32);
    wr.bytes(&compressed);
    let out = wr.finish_with_crc();
    Ok((
        out.clone(),
        Stats {
            source_bytes,
            output_bytes: out.len() as u64,
            // Naive path: full-res RGBA upload, no mips.
            mem_before: w as u64 * h as u64 * 4,
            mem_after: raw.len() as u64,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pot_targets() {
        assert_eq!(target_size(1000, 600, 2048), (512, 512));
        assert_eq!(target_size(2048, 1024, 512), (512, 256));
        assert_eq!(target_size(300, 200, 1024), (256, 128));
        assert_eq!(target_size(1, 1, 64), (1, 1));
    }
}
