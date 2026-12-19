//! `retro-tiles`: convert a PNG into a deduplicated tile set plus tile map.
//!
//! The image is cut into 8-pixel-wide tiles (8 or 16 rows high). Every pixel
//! is mapped to a global palette index (index 0 is reserved for transparency
//! when the image has any). Tiles are deduplicated including horizontally,
//! vertically and doubly mirrored copies, so the map stores a tile index plus
//! two flip bits. Tile data can be encoded in three layouts:
//!
//! * `planar-rows` – for each row, one byte per bitplane (plane 0 first);
//!   with 2 bits per pixel this is the classic "two interleaved planes".
//! * `planar-pairs` – planes are grouped in pairs; each pair stores all rows
//!   with its two planes interleaved, then the next pair follows (the common
//!   16-bit-era 4bpp layout).
//! * `packed` – chunky pixels, `bpp` bits each, most significant first.
//!
//! Map entries are little-endian u16: bits 0–11 tile index, bit 14 = H flip,
//! bit 15 = V flip. The tool rebuilds the image from tile set + map to verify
//! the conversion is lossless.

use crate::common::{hex_color, norm, Img, Result, RetroError, Rgba};
use serde::Serialize;
use std::collections::HashMap;

pub const TILE_W: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Encoding {
    PlanarRows,
    PlanarPairs,
    Packed,
}

impl Encoding {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "planar-rows" | "planar" => Ok(Encoding::PlanarRows),
            "planar-pairs" => Ok(Encoding::PlanarPairs),
            "packed" | "chunky" => Ok(Encoding::Packed),
            _ => Err(RetroError::invalid(format!(
                "unknown encoding '{s}' (planar-rows, planar-pairs, packed)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MapEntry {
    pub tile: u16,
    pub hflip: bool,
    pub vflip: bool,
}

impl MapEntry {
    pub fn to_u16(self) -> u16 {
        (self.tile & 0x0FFF) | ((self.hflip as u16) << 14) | ((self.vflip as u16) << 15)
    }
    pub fn from_u16(v: u16) -> Self {
        MapEntry {
            tile: v & 0x0FFF,
            hflip: v & (1 << 14) != 0,
            vflip: v & (1 << 15) != 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub tile_h: usize,
    pub bpp: u32,
    pub allow_flips: bool,
    pub encoding: Encoding,
}

/// One tile as palette indices, row-major, `TILE_W * tile_h` entries.
pub type Tile = Vec<u8>;

#[derive(Debug, Clone)]
pub struct Converted {
    pub palette: Vec<Rgba>,
    pub tiles: Vec<Tile>,
    pub map: Vec<MapEntry>,
    pub map_w: usize,
    pub map_h: usize,
    pub flip_hits: usize,
    pub exact_hits: usize,
}

pub fn flip_h(t: &[u8], h: usize) -> Tile {
    let mut o = vec![0; t.len()];
    for y in 0..h {
        for x in 0..TILE_W {
            o[y * TILE_W + x] = t[y * TILE_W + (TILE_W - 1 - x)];
        }
    }
    o
}

pub fn flip_v(t: &[u8], h: usize) -> Tile {
    let mut o = vec![0; t.len()];
    for y in 0..h {
        o[y * TILE_W..(y + 1) * TILE_W].copy_from_slice(&t[(h - 1 - y) * TILE_W..(h - y) * TILE_W]);
    }
    o
}

/// Build the palette (transparent first) and cut + deduplicate tiles.
pub fn convert(img: &Img, opt: &Options) -> Result<Converted> {
    let th = opt.tile_h;
    if th == 0 || !img.w.is_multiple_of(TILE_W) || !img.h.is_multiple_of(th) {
        return Err(RetroError::invalid(format!(
            "image {}x{} is not a multiple of the {}x{} tile size",
            img.w, img.h, TILE_W, th
        )));
    }
    let mut palette: Vec<Rgba> = Vec::new();
    if img.px.iter().any(|p| p[3] == 0) {
        palette.push([0, 0, 0, 0]);
    }
    let mut index: HashMap<Rgba, u8> = HashMap::new();
    for (i, c) in palette.iter().enumerate() {
        index.insert(*c, i as u8);
    }
    for p in &img.px {
        let c = norm(*p);
        if let std::collections::hash_map::Entry::Vacant(e) = index.entry(c) {
            if palette.len() >= 256 {
                return Err(RetroError::invalid("more than 256 distinct colours"));
            }
            e.insert(palette.len() as u8);
            palette.push(c);
        }
    }
    let (mw, mh) = (img.w / TILE_W, img.h / th);
    let mut tiles: Vec<Tile> = Vec::new();
    let mut lookup: HashMap<Tile, usize> = HashMap::new();
    let mut map = Vec::with_capacity(mw * mh);
    let (mut flip_hits, mut exact_hits) = (0, 0);
    for ty in 0..mh {
        for tx in 0..mw {
            let mut t = Vec::with_capacity(TILE_W * th);
            for y in 0..th {
                for x in 0..TILE_W {
                    t.push(index[&norm(img.get(tx * TILE_W + x, ty * th + y))]);
                }
            }
            let entry = if let Some(&i) = lookup.get(&t) {
                exact_hits += 1;
                MapEntry {
                    tile: i as u16,
                    hflip: false,
                    vflip: false,
                }
            } else {
                let mut found = None;
                if opt.allow_flips {
                    let h = flip_h(&t, th);
                    let v = flip_v(&t, th);
                    let hv = flip_v(&h, th);
                    for (cand, hf, vf) in [(h, true, false), (v, false, true), (hv, true, true)] {
                        if let Some(&i) = lookup.get(&cand) {
                            found = Some(MapEntry {
                                tile: i as u16,
                                hflip: hf,
                                vflip: vf,
                            });
                            break;
                        }
                    }
                }
                match found {
                    Some(e) => {
                        flip_hits += 1;
                        e
                    }
                    None => {
                        let i = tiles.len();
                        lookup.insert(t.clone(), i);
                        tiles.push(t);
                        MapEntry {
                            tile: i as u16,
                            hflip: false,
                            vflip: false,
                        }
                    }
                }
            };
            map.push(entry);
        }
    }
    Ok(Converted {
        palette,
        tiles,
        map,
        map_w: mw,
        map_h: mh,
        flip_hits,
        exact_hits,
    })
}

/// Encode one tile in the chosen layout.
pub fn encode_tile(t: &[u8], th: usize, bpp: u32, enc: Encoding) -> Vec<u8> {
    let plane_row = |plane: u32, y: usize| -> u8 {
        let mut b = 0u8;
        for x in 0..TILE_W {
            b = (b << 1) | ((t[y * TILE_W + x] >> plane) & 1);
        }
        b
    };
    let mut out = Vec::new();
    match enc {
        Encoding::PlanarRows => {
            for y in 0..th {
                for p in 0..bpp {
                    out.push(plane_row(p, y));
                }
            }
        }
        Encoding::PlanarPairs => {
            let mut p = 0;
            while p < bpp {
                for y in 0..th {
                    out.push(plane_row(p, y));
                    if p + 1 < bpp {
                        out.push(plane_row(p + 1, y));
                    }
                }
                p += 2;
            }
        }
        Encoding::Packed => {
            let (mut acc, mut nbits) = (0u32, 0u32);
            for &v in t {
                acc = (acc << bpp) | (v as u32 & ((1 << bpp) - 1));
                nbits += bpp;
                while nbits >= 8 {
                    out.push((acc >> (nbits - 8)) as u8);
                    nbits -= 8;
                }
            }
            if nbits > 0 {
                out.push((acc << (8 - nbits)) as u8);
            }
        }
    }
    out
}

/// Decode one tile previously produced by [`encode_tile`].
pub fn decode_tile(data: &[u8], th: usize, bpp: u32, enc: Encoding) -> Tile {
    let mut t = vec![0u8; TILE_W * th];
    let mut put_plane = |plane: u32, y: usize, byte: u8| {
        for x in 0..TILE_W {
            t[y * TILE_W + x] |= ((byte >> (7 - x)) & 1) << plane;
        }
    };
    match enc {
        Encoding::PlanarRows => {
            let mut i = 0;
            for y in 0..th {
                for p in 0..bpp {
                    put_plane(p, y, data[i]);
                    i += 1;
                }
            }
        }
        Encoding::PlanarPairs => {
            let (mut i, mut p) = (0, 0);
            while p < bpp {
                for y in 0..th {
                    put_plane(p, y, data[i]);
                    i += 1;
                    if p + 1 < bpp {
                        put_plane(p + 1, y, data[i]);
                        i += 1;
                    }
                }
                p += 2;
            }
        }
        Encoding::Packed => {
            let mask = (1u32 << bpp) - 1;
            for (k, v) in t.iter_mut().enumerate() {
                let bit = k * bpp as usize;
                let mut val = 0u32;
                for b in 0..bpp as usize {
                    let pos = bit + b;
                    val = (val << 1) | ((data[pos / 8] >> (7 - pos % 8)) & 1) as u32;
                }
                *v = (val & mask) as u8;
            }
        }
    }
    t
}

/// Rebuild the full image from tiles + map (used for lossless verification).
pub fn rebuild(c: &Converted, th: usize) -> Img {
    let mut img = Img::new(c.map_w * TILE_W, c.map_h * th, [0, 0, 0, 0]);
    for (i, e) in c.map.iter().enumerate() {
        let mut t = c.tiles[e.tile as usize].clone();
        if e.hflip {
            t = flip_h(&t, th);
        }
        if e.vflip {
            t = flip_v(&t, th);
        }
        let (tx, ty) = (i % c.map_w, i / c.map_w);
        for y in 0..th {
            for x in 0..TILE_W {
                img.set(
                    tx * TILE_W + x,
                    ty * th + y,
                    c.palette[t[y * TILE_W + x] as usize],
                );
            }
        }
    }
    img
}

/// Render the unique tiles as a sheet, 16 tiles per row.
pub fn sheet(c: &Converted, th: usize) -> Img {
    let cols = 16.min(c.tiles.len().max(1));
    let rows = c.tiles.len().div_ceil(cols).max(1);
    let mut img = Img::new(cols * TILE_W, rows * th, [0, 0, 0, 0]);
    for (i, t) in c.tiles.iter().enumerate() {
        let (tx, ty) = (i % cols, i / cols);
        for y in 0..th {
            for x in 0..TILE_W {
                img.set(
                    tx * TILE_W + x,
                    ty * th + y,
                    c.palette[t[y * TILE_W + x] as usize],
                );
            }
        }
    }
    img
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub width_tiles: usize,
    pub height_tiles: usize,
    pub tile_size: [usize; 2],
    pub bpp: u32,
    pub encoding: Encoding,
    pub colors: usize,
    pub palette: Vec<String>,
    pub total_tiles: usize,
    pub unique_tiles: usize,
    pub exact_duplicates: usize,
    pub flip_duplicates: usize,
    pub tileset_bytes: usize,
    pub map_bytes: usize,
    pub max_tiles: Option<usize>,
    pub roundtrip_ok: bool,
    pub problems: Vec<String>,
    pub ok: bool,
}

/// Full pipeline: convert, encode, verify and check budgets.
pub fn run(
    img: &Img,
    opt: &Options,
    max_tiles: Option<usize>,
) -> Result<(Report, Converted, Vec<u8>, Vec<u8>)> {
    if !(1..=8).contains(&opt.bpp) {
        return Err(RetroError::invalid("bpp must be 1..=8"));
    }
    let c = convert(img, opt)?;
    let mut problems = Vec::new();
    let cap = 1usize << opt.bpp;
    if c.palette.len() > cap {
        problems.push(format!(
            "{} colours do not fit in {} bpp ({} max)",
            c.palette.len(),
            opt.bpp,
            cap
        ));
    }
    if let Some(m) = max_tiles {
        if c.tiles.len() > m {
            problems.push(format!(
                "{} unique tiles exceed the budget of {}",
                c.tiles.len(),
                m
            ));
        }
    }
    if c.tiles.len() > 0x1000 {
        problems.push("more than 4096 unique tiles cannot be addressed by the map".into());
    }
    let mut tileset = Vec::new();
    for t in &c.tiles {
        tileset.extend(encode_tile(t, opt.tile_h, opt.bpp, opt.encoding));
    }
    let map: Vec<u8> = c
        .map
        .iter()
        .flat_map(|e| e.to_u16().to_le_bytes())
        .collect();
    // Verify: decode the encoded bytes back and rebuild the picture.
    let per = tileset.len() / c.tiles.len().max(1);
    let decoded_ok = c.palette.len() > cap
        || c.tiles.iter().enumerate().all(|(i, t)| {
            decode_tile(
                &tileset[i * per..(i + 1) * per],
                opt.tile_h,
                opt.bpp,
                opt.encoding,
            ) == *t
        });
    let rebuilt = rebuild(&c, opt.tile_h);
    let same = rebuilt.px.iter().zip(&img.px).all(|(a, b)| *a == norm(*b));
    let roundtrip_ok = decoded_ok && same;
    if !roundtrip_ok {
        problems.push("round-trip verification failed".into());
    }
    let report = Report {
        width_tiles: c.map_w,
        height_tiles: c.map_h,
        tile_size: [TILE_W, opt.tile_h],
        bpp: opt.bpp,
        encoding: opt.encoding,
        colors: c.palette.len(),
        palette: c.palette.iter().map(|p| hex_color(*p)).collect(),
        total_tiles: c.map.len(),
        unique_tiles: c.tiles.len(),
        exact_duplicates: c.exact_hits,
        flip_duplicates: c.flip_hits,
        tileset_bytes: tileset.len(),
        map_bytes: map.len(),
        max_tiles,
        roundtrip_ok,
        ok: problems.is_empty(),
        problems,
    };
    Ok((report, c, tileset, map))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(flipped: bool) -> Img {
        // Two 8x8 tiles: an asymmetric "L" and its mirror image.
        let mut img = Img::new(16, 8, [0, 0, 0, 255]);
        for y in 0..8 {
            img.set(0, y, [255, 255, 255, 255]);
            img.set(if flipped { 15 } else { 8 }, y, [255, 255, 255, 255]);
        }
        for x in 0..4 {
            img.set(x, 7, [255, 0, 0, 255]);
            img.set(if flipped { 15 - x } else { 8 + x }, 7, [255, 0, 0, 255]);
        }
        img
    }

    fn opts(flips: bool, enc: Encoding) -> Options {
        Options {
            tile_h: 8,
            bpp: 2,
            allow_flips: flips,
            encoding: enc,
        }
    }

    #[test]
    fn dedups_mirrored_tiles() {
        let img = checker(true);
        let c = convert(&img, &opts(true, Encoding::PlanarRows)).unwrap();
        assert_eq!(c.tiles.len(), 1);
        assert!(c.map[1].hflip && !c.map[1].vflip);
        let c2 = convert(&img, &opts(false, Encoding::PlanarRows)).unwrap();
        assert_eq!(c2.tiles.len(), 2);
        assert_eq!(
            convert(&checker(false), &opts(true, Encoding::Packed))
                .unwrap()
                .tiles
                .len(),
            1
        );
    }

    #[test]
    fn planar_rows_encoding_is_known_bytes() {
        let mut t = vec![0u8; 64];
        t[0] = 3; // first pixel colour 3 -> both planes MSB set
        t[7] = 1; // last pixel colour 1 -> plane 0 LSB set
        let e = encode_tile(&t, 8, 2, Encoding::PlanarRows);
        assert_eq!(e.len(), 16);
        assert_eq!(e[0], 0b1000_0001);
        assert_eq!(e[1], 0b1000_0000);
    }

    #[test]
    fn all_encodings_round_trip() {
        let t: Vec<u8> = (0..64).map(|i| (i * 7 % 16) as u8).collect();
        for enc in [
            Encoding::PlanarRows,
            Encoding::PlanarPairs,
            Encoding::Packed,
        ] {
            for bpp in [1u32, 2, 3, 4, 8] {
                let tb: Vec<u8> = t.iter().map(|v| v & ((1u16 << bpp) - 1) as u8).collect();
                let e = encode_tile(&tb, 8, bpp, enc);
                assert_eq!(e.len(), 8 * bpp as usize);
                assert_eq!(decode_tile(&e, 8, bpp, enc), tb, "{enc:?} {bpp}bpp");
            }
        }
    }

    #[test]
    fn budget_and_roundtrip_reported() {
        let img = checker(true);
        let (r, ..) = run(&img, &opts(false, Encoding::PlanarPairs), Some(1)).unwrap();
        assert!(r.roundtrip_ok);
        assert!(!r.ok);
        assert_eq!(
            MapEntry::from_u16(
                MapEntry {
                    tile: 5,
                    hflip: true,
                    vflip: true
                }
                .to_u16()
            )
            .tile,
            5
        );
    }
}
