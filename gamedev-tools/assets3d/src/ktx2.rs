//! KTX2 container: writer (mip chain, optional BC1/BC3/ETC2 compression,
//! basic Data Format Descriptor, key/value data), reader and validator.

use crate::bc1::{self, BcFormat, Method};
use crate::common::{A3dError, Result, Rgba8};
use crate::etc2::{self, EtcOptions};
use serde::Serialize;

pub const KTX2_ID: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TexFormat {
    Rgba8,
    Bc1,
    Bc3,
    Etc2Rgb,
}

impl TexFormat {
    pub fn vk_format(self) -> u32 {
        match self {
            TexFormat::Rgba8 => 37,    // VK_FORMAT_R8G8B8A8_UNORM
            TexFormat::Bc1 => 133,     // VK_FORMAT_BC1_RGBA_UNORM_BLOCK
            TexFormat::Bc3 => 137,     // VK_FORMAT_BC3_UNORM_BLOCK
            TexFormat::Etc2Rgb => 147, // VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK
        }
    }
    pub fn from_vk(v: u32) -> Option<TexFormat> {
        match v {
            37 => Some(TexFormat::Rgba8),
            133 => Some(TexFormat::Bc1),
            137 => Some(TexFormat::Bc3),
            147 => Some(TexFormat::Etc2Rgb),
            _ => None,
        }
    }
    /// (block width, block height, bytes per block)
    pub fn block(self) -> (u32, u32, usize) {
        match self {
            TexFormat::Rgba8 => (1, 1, 4),
            TexFormat::Bc1 | TexFormat::Etc2Rgb => (4, 4, 8),
            TexFormat::Bc3 => (4, 4, 16),
        }
    }
    fn color_model(self) -> u8 {
        match self {
            TexFormat::Rgba8 => 1,     // RGBSDA
            TexFormat::Bc1 => 128,     // BC1A
            TexFormat::Bc3 => 130,     // BC3
            TexFormat::Etc2Rgb => 161, // ETC2
        }
    }
    pub fn level_size(self, w: u32, h: u32) -> usize {
        let (bw, bh, bb) = self.block();
        (w.div_ceil(bw) * h.div_ceil(bh)) as usize * bb
    }
    fn alignment(self) -> usize {
        let bb = self.block().2;
        // lcm(block bytes, 4)
        if bb.is_multiple_of(4) {
            bb
        } else {
            bb * 4
        }
    }
}

/// Build a mip chain by box filtering (`max_levels` 0 → full chain).
pub fn build_mips(img: &Rgba8, max_levels: u32) -> Vec<Rgba8> {
    let full = 32 - img.width.max(img.height).max(1).leading_zeros();
    let n = if max_levels == 0 {
        full
    } else {
        max_levels.min(full)
    };
    let mut out = vec![img.clone()];
    while (out.len() as u32) < n {
        let next = out.last().map(Rgba8::half).unwrap_or_else(|| img.clone());
        out.push(next);
    }
    out
}

pub fn encode_level(img: &Rgba8, fmt: TexFormat) -> Vec<u8> {
    match fmt {
        TexFormat::Rgba8 => img.data.clone(),
        TexFormat::Bc1 => bc1::encode_image(img, BcFormat::Bc1, Method::Cluster),
        TexFormat::Bc3 => bc1::encode_image(img, BcFormat::Bc3, Method::Cluster),
        TexFormat::Etc2Rgb => etc2::encode_image(img, EtcOptions::default()),
    }
}

pub fn decode_level(data: &[u8], w: u32, h: u32, fmt: TexFormat) -> Result<Rgba8> {
    match fmt {
        TexFormat::Rgba8 => {
            let need = (w * h * 4) as usize;
            if data.len() < need {
                return Err(A3dError::invalid("RGBA8 level too short"));
            }
            Ok(Rgba8 {
                width: w,
                height: h,
                data: data[..need].to_vec(),
            })
        }
        TexFormat::Bc1 => bc1::decode_image(data, w, h, BcFormat::Bc1),
        TexFormat::Bc3 => bc1::decode_image(data, w, h, BcFormat::Bc3),
        TexFormat::Etc2Rgb => etc2::decode_image(data, w, h).map(|r| r.0),
    }
}

fn dfd(fmt: TexFormat, srgb: bool) -> Vec<u8> {
    // (bitOffset, bitLength, channelId, lower, upper)
    let samples: Vec<(u16, u8, u8, u32, u32)> = match fmt {
        TexFormat::Rgba8 => vec![
            (0, 8, 0, 0, 255),
            (8, 8, 1, 0, 255),
            (16, 8, 2, 0, 255),
            (24, 8, 15, 0, 255),
        ],
        TexFormat::Bc1 => vec![(0, 64, 0, 0, u32::MAX)],
        TexFormat::Bc3 => vec![(0, 64, 15, 0, u32::MAX), (64, 64, 0, 0, u32::MAX)],
        TexFormat::Etc2Rgb => vec![(0, 64, 2, 0, u32::MAX)],
    };
    let (bw, bh, bb) = fmt.block();
    let block_size = 24 + 16 * samples.len();
    let mut d = Vec::new();
    d.extend_from_slice(&((block_size + 4) as u32).to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes()); // vendor 0, type 0
    d.extend_from_slice(&2u16.to_le_bytes());
    d.extend_from_slice(&(block_size as u16).to_le_bytes());
    d.extend_from_slice(&[fmt.color_model(), 1, if srgb { 2 } else { 1 }, 0]);
    d.extend_from_slice(&[(bw - 1) as u8, (bh - 1) as u8, 0, 0]);
    d.extend_from_slice(&[bb as u8, 0, 0, 0, 0, 0, 0, 0]);
    for (off, len, ch, lo, hi) in samples {
        d.extend_from_slice(&off.to_le_bytes());
        d.push(len - 1);
        d.push(ch);
        d.extend_from_slice(&[0, 0, 0, 0]);
        d.extend_from_slice(&lo.to_le_bytes());
        d.extend_from_slice(&hi.to_le_bytes());
    }
    d
}

/// Write a 2D KTX2 file. `levels[0]` is the base level.
pub fn write_ktx2(
    fmt: TexFormat,
    width: u32,
    height: u32,
    levels: &[Vec<u8>],
    writer: &str,
) -> Vec<u8> {
    let n = levels.len();
    let index_end = 80 + 24 * n;
    let dfd = dfd(fmt, false);
    let dfd_off = index_end;
    let mut kvd = Vec::new();
    let kv = format!("KTXwriter\0{writer}\0");
    kvd.extend_from_slice(&(kv.len() as u32).to_le_bytes());
    kvd.extend_from_slice(kv.as_bytes());
    while kvd.len() % 4 != 0 {
        kvd.push(0);
    }
    let kvd_off = dfd_off + dfd.len();
    let mut out = Vec::new();
    out.extend_from_slice(&KTX2_ID);
    for v in [fmt.vk_format(), 1, width, height, 0, 0, 1, n as u32, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(dfd_off as u32).to_le_bytes());
    out.extend_from_slice(&(dfd.len() as u32).to_le_bytes());
    out.extend_from_slice(&(kvd_off as u32).to_le_bytes());
    out.extend_from_slice(&(kvd.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    // Level data: smallest mip first, each aligned.
    let align = fmt.alignment();
    let mut pos = kvd_off + kvd.len();
    let mut offsets = vec![0usize; n];
    for l in (0..n).rev() {
        pos = pos.div_ceil(align) * align;
        offsets[l] = pos;
        pos += levels[l].len();
    }
    for l in 0..n {
        out.extend_from_slice(&(offsets[l] as u64).to_le_bytes());
        out.extend_from_slice(&(levels[l].len() as u64).to_le_bytes());
        out.extend_from_slice(&(levels[l].len() as u64).to_le_bytes());
    }
    out.extend_from_slice(&dfd);
    out.extend_from_slice(&kvd);
    for l in (0..n).rev() {
        out.resize(offsets[l], 0);
        out.extend_from_slice(&levels[l]);
    }
    out
}

#[derive(Clone, Debug, Serialize)]
pub struct LevelInfo {
    pub level: usize,
    pub width: u32,
    pub height: u32,
    pub offset: u64,
    pub length: u64,
    pub expected: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Ktx2Info {
    pub vk_format: u32,
    pub format: Option<TexFormat>,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub layers: u32,
    pub faces: u32,
    pub level_count: u32,
    pub supercompression: u32,
    pub levels: Vec<LevelInfo>,
    pub key_values: Vec<(String, String)>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

fn rd32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .unwrap_or(0)
}
fn rd64(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8)
        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        .unwrap_or(0)
}

/// Parse and validate a KTX2 file. Structural problems are collected in
/// `errors`; only an unreadable header is a hard error.
pub fn inspect(bytes: &[u8]) -> Result<Ktx2Info> {
    if bytes.len() < 80 || bytes[0..12] != KTX2_ID {
        return Err(A3dError::parse(
            "KTX2",
            "bad identifier or file shorter than header",
        ));
    }
    let mut info = Ktx2Info {
        vk_format: rd32(bytes, 12),
        format: TexFormat::from_vk(rd32(bytes, 12)),
        width: rd32(bytes, 20),
        height: rd32(bytes, 24),
        depth: rd32(bytes, 28),
        layers: rd32(bytes, 32),
        faces: rd32(bytes, 36),
        level_count: rd32(bytes, 40),
        supercompression: rd32(bytes, 44),
        levels: Vec::new(),
        key_values: Vec::new(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    let type_size = rd32(bytes, 16);
    let (e, w) = (&mut info.errors, &mut info.warnings);
    if info.format.is_none() {
        w.push(format!(
            "vkFormat {} not known to this tool; size checks skipped",
            info.vk_format
        ));
    }
    if type_size != 1 {
        e.push(format!(
            "typeSize {type_size} (must be 1 for 8-bit and block formats)"
        ));
    }
    if info.width == 0 {
        e.push("pixelWidth is 0".into());
    }
    if info.depth != 0 {
        w.push("3D textures are not checked in depth".into());
    }
    if info.faces != 1 && info.faces != 6 {
        e.push(format!("faceCount {} (must be 1 or 6)", info.faces));
    }
    if info.supercompression > 3 {
        e.push(format!(
            "unknown supercompressionScheme {}",
            info.supercompression
        ));
    }
    let max_levels = 32 - info.width.max(info.height).max(1).leading_zeros();
    if info.level_count > max_levels {
        e.push(format!(
            "levelCount {} > {max_levels} possible levels",
            info.level_count
        ));
    }
    let n = info.level_count.clamp(1, 64) as usize;
    let index_end = 80 + 24 * n;
    if bytes.len() < index_end {
        e.push("file truncated inside the level index".into());
        return Ok(info);
    }
    let (dfd_off, dfd_len) = (rd32(bytes, 48) as usize, rd32(bytes, 52) as usize);
    let (kvd_off, kvd_len) = (rd32(bytes, 56) as usize, rd32(bytes, 60) as usize);
    let (sgd_off, sgd_len) = (rd64(bytes, 64), rd64(bytes, 72));
    if dfd_off != index_end {
        e.push(format!(
            "dfdByteOffset {dfd_off} should immediately follow the level index ({index_end})"
        ));
    }
    if dfd_off + dfd_len > bytes.len() || dfd_len < 28 {
        e.push("DFD out of bounds or too small".into());
    } else {
        let d = &bytes[dfd_off..dfd_off + dfd_len];
        if rd32(d, 0) as usize != dfd_len {
            e.push(format!(
                "dfdTotalSize {} != dfdByteLength {dfd_len}",
                rd32(d, 0)
            ));
        }
        let word0 = rd32(d, 4);
        let version = u16::from_le_bytes([d[8], d[9]]);
        let block_size = u16::from_le_bytes([d[10], d[11]]) as usize;
        if word0 != 0 || version != 2 {
            e.push(format!(
                "DFD basic block: vendor/type word {word0:#x}, version {version} (want 0, 2)"
            ));
        }
        if block_size < 24 || !(block_size - 24).is_multiple_of(16) || block_size + 4 > dfd_len {
            e.push(format!("DFD descriptorBlockSize {block_size} invalid"));
        }
        if let Some(f) = info.format {
            let (bw, bh, bb) = f.block();
            if d[12] != f.color_model() {
                e.push(format!(
                    "DFD colorModel {} != {} expected for format",
                    d[12],
                    f.color_model()
                ));
            }
            if d[16] as u32 + 1 != bw || d[17] as u32 + 1 != bh {
                e.push("DFD texelBlockDimension does not match vkFormat".into());
            }
            if d[20] as usize != bb {
                e.push(format!("DFD bytesPlane0 {} != block size {bb}", d[20]));
            }
        }
    }
    if kvd_len > 0 {
        if kvd_off + kvd_len > bytes.len() {
            e.push("key/value data out of bounds".into());
        } else {
            let kv = &bytes[kvd_off..kvd_off + kvd_len];
            let mut p = 0;
            let mut last_key = String::new();
            while p + 4 <= kv.len() {
                let len = rd32(kv, p) as usize;
                if len == 0 || p + 4 + len > kv.len() {
                    e.push(format!("key/value entry at {p} overruns kvd"));
                    break;
                }
                let entry = &kv[p + 4..p + 4 + len];
                match entry.iter().position(|&c| c == 0) {
                    Some(z) => {
                        let key = String::from_utf8_lossy(&entry[..z]).to_string();
                        let val = String::from_utf8_lossy(&entry[z + 1..])
                            .trim_end_matches('\0')
                            .to_string();
                        if key < last_key {
                            w.push(format!("key '{key}' not sorted"));
                        }
                        last_key.clone_from(&key);
                        info.key_values.push((key, val));
                    }
                    None => e.push("key without NUL terminator".into()),
                }
                p = (p + 4 + len).div_ceil(4) * 4;
            }
        }
    }
    if info.supercompression == 0 && (sgd_off != 0 || sgd_len != 0) {
        w.push("supercompression global data present without a scheme".into());
    }
    let mut prev_offset: Option<u64> = None;
    for l in 0..n {
        let o = 80 + 24 * l;
        let (off, len, ulen) = (rd64(bytes, o), rd64(bytes, o + 8), rd64(bytes, o + 16));
        let lw = (info.width >> l).max(1);
        let lh = (info.height >> l).max(1);
        let expected = info
            .format
            .map(|f| f.level_size(lw, lh) as u64 * info.faces.max(1) as u64);
        if off + len > bytes.len() as u64 {
            e.push(format!(
                "level {l}: data [{off}, +{len}) beyond end of file ({})",
                bytes.len()
            ));
        }
        if let Some(x) = expected {
            if info.supercompression == 0 && len != x {
                e.push(format!(
                    "level {l}: byteLength {len} != expected {x} for {lw}x{lh}"
                ));
            }
        }
        if info.supercompression == 0 && ulen != len {
            e.push(format!(
                "level {l}: uncompressedByteLength {ulen} != byteLength {len}"
            ));
        }
        if let Some(f) = info.format {
            if info.supercompression == 0 && off % f.alignment() as u64 != 0 {
                e.push(format!(
                    "level {l}: offset {off} not aligned to {}",
                    f.alignment()
                ));
            }
        }
        if let Some(p) = prev_offset {
            if off >= p {
                e.push(format!(
                    "level {l}: smaller mips must be stored before larger ones"
                ));
            }
        }
        prev_offset = Some(off);
        info.levels.push(LevelInfo {
            level: l,
            width: lw,
            height: lh,
            offset: off,
            length: len,
            expected,
        });
    }
    Ok(info)
}

/// Borrow the payload of one level (after a successful inspect).
pub fn level_data<'a>(bytes: &'a [u8], info: &Ktx2Info, level: usize) -> Result<&'a [u8]> {
    let l = info
        .levels
        .get(level)
        .ok_or_else(|| A3dError::invalid(format!("level {level} does not exist")))?;
    bytes
        .get(l.offset as usize..(l.offset + l.length) as usize)
        .ok_or_else(|| A3dError::invalid(format!("level {level} out of bounds")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img() -> Rgba8 {
        let mut i = Rgba8::new(20, 12);
        for y in 0..12 {
            for x in 0..20 {
                i.set(x, y, [(x * 12) as u8, (y * 20) as u8, 90, 255]);
            }
        }
        i
    }

    #[test]
    fn write_then_validate_all_formats() {
        for fmt in [
            TexFormat::Rgba8,
            TexFormat::Bc1,
            TexFormat::Bc3,
            TexFormat::Etc2Rgb,
        ] {
            let mips = build_mips(&img(), 0);
            assert_eq!(mips.len(), 5); // 20x12 → 10x6 → 5x3 → 2x1 → 1x1
            let levels: Vec<Vec<u8>> = mips.iter().map(|m| encode_level(m, fmt)).collect();
            let file = write_ktx2(fmt, 20, 12, &levels, "test");
            let info = inspect(&file).unwrap();
            assert!(info.errors.is_empty(), "{fmt:?}: {:?}", info.errors);
            assert_eq!(info.key_values[0].0, "KTXwriter");
            let d = level_data(&file, &info, 0).unwrap();
            let dec = decode_level(d, 20, 12, fmt).unwrap();
            assert_eq!(dec.width, 20);
        }
    }

    #[test]
    fn detects_corruption() {
        let levels = vec![encode_level(&img(), TexFormat::Rgba8)];
        let mut file = write_ktx2(TexFormat::Rgba8, 20, 12, &levels, "t");
        // Shrink level 0 byteLength.
        file[88..96].copy_from_slice(&100u64.to_le_bytes());
        let info = inspect(&file).unwrap();
        assert!(info.errors.iter().any(|e| e.contains("byteLength")));
        assert!(inspect(b"garbage").is_err());
    }
}
