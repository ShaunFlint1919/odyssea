//! ETC1 / ETC2 RGB block codec.
//!
//! Encoder: ETC1 individual (444+444) and differential (555+333) modes for
//! both flip orientations, with a ±1 base-colour neighbourhood search over
//! all 8 intensity tables, plus the ETC2 planar mode (least-squares plane
//! fit). Decoder: every ETC2 RGB mode (individual, differential, T, H,
//! planar). Output container: KTX 1.1.

use crate::common::{A3dError, Result, Rgba8};

pub const MODIFIERS: [[i32; 2]; 8] = [
    [2, 8],
    [5, 17],
    [9, 29],
    [13, 42],
    [18, 60],
    [24, 80],
    [33, 106],
    [47, 183],
];
const DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];

pub const GL_ETC1_RGB8: u32 = 0x8D64;
pub const GL_COMPRESSED_RGB8_ETC2: u32 = 0x9274;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum EtcMode {
    Individual,
    Differential,
    T,
    H,
    Planar,
}

/// Encoder options.
#[derive(Clone, Copy, Debug)]
pub struct EtcOptions {
    /// Allow ETC2-only modes (planar). Off → output is valid ETC1.
    pub etc2: bool,
    /// Search ±1 around the quantised base colours.
    pub refine: bool,
    /// Use the unoptimised (pre-benchmark) search; same output, slower.
    pub reference: bool,
}

impl Default for EtcOptions {
    fn default() -> Self {
        EtcOptions {
            etc2: true,
            refine: true,
            reference: false,
        }
    }
}

#[inline]
fn clamp255(v: i32) -> i32 {
    v.clamp(0, 255)
}
#[inline]
fn ext4(v: i32) -> i32 {
    v * 17
}
#[inline]
fn ext5(v: i32) -> i32 {
    (v << 3) | (v >> 2)
}
#[inline]
fn ext6(v: i32) -> i32 {
    (v << 2) | (v >> 4)
}
#[inline]
fn ext7(v: i32) -> i32 {
    (v << 1) | (v >> 6)
}

/// Pixel coordinates of the 8 pixels of a sub-block.
fn subblock_pixels(flip: bool, sub: usize) -> [(usize, usize); 8] {
    let mut out = [(0, 0); 8];
    let mut k = 0;
    for y in 0..4 {
        for x in 0..4 {
            let inside = if flip {
                (y >= 2) as usize == sub
            } else {
                (x >= 2) as usize == sub
            };
            if inside {
                out[k] = (x, y);
                k += 1;
            }
        }
    }
    out
}

/// Best per-pixel modifiers for a base colour (8-bit) and table.
/// Returns (error, 2-bit codes per pixel). Used for the winning candidate.
#[inline]
fn eval_subblock(px: &[[i32; 3]; 8], base: [i32; 3], table: usize) -> (i64, [u8; 8]) {
    let m = MODIFIERS[table];
    let mods = [m[0], m[1], -m[0], -m[1]];
    let mut err = 0i64;
    let mut codes = [0u8; 8];
    for (i, p) in px.iter().enumerate() {
        let mut best = i32::MAX;
        let mut bc = 0u8;
        for (code, &md) in mods.iter().enumerate() {
            let dr = clamp255(base[0] + md) - p[0];
            let dg = clamp255(base[1] + md) - p[1];
            let db = clamp255(base[2] + md) - p[2];
            let e = dr * dr + dg * dg + db * db;
            if e < best {
                best = e;
                bc = code as u8;
            }
        }
        err += best as i64;
        codes[i] = bc;
    }
    (err, codes)
}

/// Error of a (base, table) candidate, or `None` as soon as the running
/// sum reaches `bound` (it could then never win the strict `<` test, so the
/// search result is unchanged). The 12 clamped palette values are hoisted
/// out of the pixel loop.
#[inline(always)]
fn subblock_error_bounded(
    px: &[[i32; 3]; 8],
    base: [i32; 3],
    table: usize,
    bound: i32,
) -> Option<i32> {
    let m = MODIFIERS[table];
    let mods = [m[0], m[1], -m[0], -m[1]];
    let mut pal = [[0i32; 3]; 4];
    for k in 0..4 {
        for c in 0..3 {
            pal[k][c] = clamp255(base[c] + mods[k]);
        }
    }
    let mut err = 0i32;
    for p in px {
        let mut best = i32::MAX;
        for q in &pal {
            let dr = q[0] - p[0];
            let dg = q[1] - p[1];
            let db = q[2] - p[2];
            best = best.min(dr * dr + dg * dg + db * db);
        }
        err += best;
        if err >= bound {
            return None;
        }
    }
    Some(err)
}

/// Clamp-free form of `subblock_error_bounded`. When no palette entry can
/// leave [0, 255], sum_c (B_c + m - p_c)^2 = D2 + m * (2d + 3m) with
/// d = sum_c (B_c - p_c) and D2 = sum_c (B_c - p_c)^2, both of which depend
/// only on the base colour, not on the table. Integer-exact.
#[inline(always)]
fn subblock_error_closed(d: &[i32; 8], d2: &[i32; 8], table: usize, bound: i32) -> Option<i32> {
    // Over the modifiers {+a, +b, -a, -b}: min_k m_k (2d + 3 m_k)
    //   = min(3a^2 - 2a|d|, 3b^2 - 2b|d|).
    let [a, b] = MODIFIERS[table];
    let (a3, b3) = (3 * a * a, 3 * b * b);
    let (a2, b2) = (2 * a, 2 * b);
    let mut err = 0i32;
    for i in 0..8 {
        let ad = d[i].abs();
        err += d2[i] + (a3 - a2 * ad).min(b3 - b2 * ad);
        if err >= bound {
            return None;
        }
    }
    Some(err)
}

#[derive(Clone, Copy)]
struct SubFit {
    err: i64,
    q: [i32; 3],
    table: usize,
    codes: [u8; 8],
}

/// Search base colours (quantised with `bits`) and tables for one sub-block.
/// `allowed` restricts candidates (used for the differential second colour).
fn fit_subblock<F: Fn([i32; 3]) -> bool>(
    px: &[[i32; 3]; 8],
    bits: u32,
    opts: EtcOptions,
    allowed: F,
) -> Option<SubFit> {
    if opts.reference {
        fit_subblock_reference(px, bits, opts.refine, allowed)
    } else {
        fit_subblock_fast(px, bits, opts.refine, allowed)
    }
}

/// Pre-optimisation search: plain nested loops, full evaluation of every
/// (base, table) candidate, first strict minimum wins.
fn fit_subblock_reference<F: Fn([i32; 3]) -> bool>(
    px: &[[i32; 3]; 8],
    bits: u32,
    refine: bool,
    allowed: F,
) -> Option<SubFit> {
    let maxq = (1 << bits) - 1;
    let mut avg = [0i32; 3];
    for p in px {
        for c in 0..3 {
            avg[c] += p[c];
        }
    }
    let mut q0 = [0i32; 3];
    for c in 0..3 {
        q0[c] = ((avg[c] as f32 / 8.0) * maxq as f32 / 255.0).round() as i32;
    }
    let ext = |v: i32| if bits == 4 { ext4(v) } else { ext5(v) };
    let r = if refine { 1 } else { 0 };
    let mut best: Option<SubFit> = None;
    for dr in -r..=r {
        for dg in -r..=r {
            for db in -r..=r {
                let q = [q0[0] + dr, q0[1] + dg, q0[2] + db];
                if q.iter().any(|&v| v < 0 || v > maxq) || !allowed(q) {
                    continue;
                }
                let base = [ext(q[0]), ext(q[1]), ext(q[2])];
                for t in 0..8 {
                    let (err, codes) = eval_subblock(px, base, t);
                    if best.is_none_or(|b| err < b.err) {
                        best = Some(SubFit {
                            err,
                            q,
                            table: t,
                            codes,
                        });
                    }
                }
            }
        }
    }
    best
}

/// Optimised search with identical results: centre-first ordering with
/// index tie-breaks, bounded early exit and the clamp-free closed form.
fn fit_subblock_fast<F: Fn([i32; 3]) -> bool>(
    px: &[[i32; 3]; 8],
    bits: u32,
    refine: bool,
    allowed: F,
) -> Option<SubFit> {
    let maxq = (1 << bits) - 1;
    let mut avg = [0i32; 3];
    for p in px {
        for c in 0..3 {
            avg[c] += p[c];
        }
    }
    let mut q0 = [0i32; 3];
    for c in 0..3 {
        q0[c] = ((avg[c] as f32 / 8.0) * maxq as f32 / 255.0).round() as i32;
    }
    let ext = |v: i32| if bits == 4 { ext4(v) } else { ext5(v) };
    let r = if refine { 1 } else { 0 };
    // Candidates are ranked by (error, enumeration index) — exactly the
    // first-strict-minimum of the plain nested loops. The centre colour is
    // evaluated first so the early-exit bound is tight from the start.
    let mut best: Option<([i32; 3], usize)> = None;
    let mut best_err = i32::MAX;
    let mut best_idx = usize::MAX;
    let mut try_candidate = |d: [i32; 3], best: &mut Option<([i32; 3], usize)>| {
        let q = [q0[0] + d[0], q0[1] + d[1], q0[2] + d[2]];
        if q.iter().any(|&v| v < 0 || v > maxq) || !allowed(q) {
            return;
        }
        let base = [ext(q[0]), ext(q[1]), ext(q[2])];
        let cidx = (((d[0] + 1) * 9 + (d[1] + 1) * 3 + (d[2] + 1)) * 8) as usize;
        let mut dsum = [0i32; 8];
        let mut dsq = [0i32; 8];
        for (i, p) in px.iter().enumerate() {
            let (e0, e1, e2) = (base[0] - p[0], base[1] - p[1], base[2] - p[2]);
            dsum[i] = e0 + e1 + e2;
            dsq[i] = e0 * e0 + e1 * e1 + e2 * e2;
        }
        let bmin = base[0].min(base[1]).min(base[2]);
        let bmax = base[0].max(base[1]).max(base[2]);
        for t in 0..8 {
            let idx = cidx + t;
            // Earlier candidates also win ties.
            let bound = if idx < best_idx {
                best_err.saturating_add(1)
            } else {
                best_err
            };
            let big = MODIFIERS[t][1];
            let res = if bmin - big >= 0 && bmax + big <= 255 {
                subblock_error_closed(&dsum, &dsq, t, bound)
            } else {
                subblock_error_bounded(px, base, t, bound)
            };
            if let Some(err) = res {
                best_err = err;
                best_idx = idx;
                *best = Some((q, t));
            }
        }
    };
    try_candidate([0, 0, 0], &mut best);
    for dr in -r..=r {
        for dg in -r..=r {
            for db in -r..=r {
                if (dr, dg, db) != (0, 0, 0) {
                    try_candidate([dr, dg, db], &mut best);
                }
            }
        }
    }
    best.map(|(q, table)| {
        let (err, codes) = eval_subblock(px, [ext(q[0]), ext(q[1]), ext(q[2])], table);
        SubFit {
            err,
            q,
            table,
            codes,
        }
    })
}

fn gather(rgb: &[[i32; 3]; 16], flip: bool, sub: usize) -> [[i32; 3]; 8] {
    let mut out = [[0; 3]; 8];
    for (k, (x, y)) in subblock_pixels(flip, sub).iter().enumerate() {
        out[k] = rgb[y * 4 + x];
    }
    out
}

fn pack_indices(flip: bool, codes: [[u8; 8]; 2]) -> u64 {
    let mut bits = 0u64;
    for (sub, cs) in codes.iter().enumerate() {
        for (k, (x, y)) in subblock_pixels(flip, sub).iter().enumerate() {
            let j = x * 4 + y;
            let c = cs[k] as u64;
            bits |= ((c >> 1) & 1) << (16 + j);
            bits |= (c & 1) << j;
        }
    }
    bits
}

fn block_error(rgb: &[[i32; 3]; 16], block: &[u8; 8]) -> i64 {
    let dec = decode_block(block);
    let mut e = 0i64;
    for i in 0..16 {
        for c in 0..3 {
            let d = (dec[i][c] as i32 - rgb[i][c]) as i64;
            e += d * d;
        }
    }
    e
}

/// ETC2 planar fit. Returns the encoded block.
fn encode_planar(rgb: &[[i32; 3]; 16]) -> [u8; 8] {
    let mut o = [0i32; 3];
    let mut h = [0i32; 3];
    let mut v = [0i32; 3];
    for c in 0..3 {
        let (mut sum, mut sx, mut sy) = (0f32, 0f32, 0f32);
        for y in 0..4 {
            for x in 0..4 {
                let p = rgb[y * 4 + x][c] as f32;
                sum += p;
                sx += (x as f32 - 1.5) * p;
                sy += (y as f32 - 1.5) * p;
            }
        }
        let b = sx / 20.0;
        let cc = sy / 20.0;
        let a = sum / 16.0 - 1.5 * b - 1.5 * cc;
        let (bits_max, oo, hh, vv) = (
            if c == 1 { 127.0 } else { 63.0 },
            a,
            a + 4.0 * b,
            a + 4.0 * cc,
        );
        let qz = |x: f32| ((x * bits_max / 255.0).round() as i32).clamp(0, bits_max as i32);
        o[c] = qz(oo);
        h[c] = qz(hh);
        v[c] = qz(vv);
    }
    pack_planar(o, h, v)
}

fn pack_planar(o: [i32; 3], h: [i32; 3], v: [i32; 3]) -> [u8; 8] {
    let (ro, go, bo) = (o[0] as u64, o[1] as u64, o[2] as u64);
    let (rh, gh, bh) = (h[0] as u64, h[1] as u64, h[2] as u64);
    let (rv, gv, bv) = (v[0] as u64, v[1] as u64, v[2] as u64);
    let mut w = 0u64;
    w |= ro << 57; // bits 62..57
    w |= ((go >> 6) & 1) << 56;
    w |= (go & 0x3f) << 49; // 54..49
    w |= ((bo >> 5) & 1) << 48;
    w |= ((bo >> 3) & 3) << 43; // 44..43
    w |= ((bo >> 1) & 3) << 40; // 41..40
    w |= (bo & 1) << 39;
    w |= ((rh >> 1) & 0x1f) << 34; // 38..34
    w |= 1 << 33; // diff bit
    w |= (rh & 1) << 32;
    w |= gh << 25; // 31..25
    w |= bh << 19; // 24..19
    w |= rv << 13; // 18..13
    w |= gv << 6; // 12..6
    w |= bv; // 5..0
             // Steering bits so R and G stay in range but B overflows.
    let r5 = (w >> 59) & 0xf;
    let dr = sext3((w >> 56) & 7);
    if (r5 as i32) + dr < 0 {
        w |= 1 << 63;
    }
    let g5 = (w >> 51) & 0xf;
    let dg = sext3((w >> 48) & 7);
    if (g5 as i32) + dg < 0 {
        w |= 1 << 55;
    }
    let b43 = (w >> 43) & 3;
    let b21 = (w >> 40) & 3;
    if b43 + b21 < 4 {
        w |= 1 << 42; // B small, dB negative → underflow
    } else {
        w |= 7 << 45; // B ≥ 28, dB ≥ 0 → overflow
    }
    w.to_be_bytes()
}

#[inline]
fn sext3(v: u64) -> i32 {
    let v = v as i32;
    if v >= 4 {
        v - 8
    } else {
        v
    }
}

/// Encode one 4x4 RGB block (alpha ignored).
pub fn encode_block(px: &[[u8; 4]; 16], opts: EtcOptions) -> [u8; 8] {
    let mut rgb = [[0i32; 3]; 16];
    for i in 0..16 {
        rgb[i] = [px[i][0] as i32, px[i][1] as i32, px[i][2] as i32];
    }
    let mut best: Option<(i64, [u8; 8])> = None;
    let mut consider = |err: i64, blk: [u8; 8]| {
        if best.is_none_or(|b| err < b.0) {
            best = Some((err, blk));
        }
    };
    for flip in [false, true] {
        let s0 = gather(&rgb, flip, 0);
        let s1 = gather(&rgb, flip, 1);
        // Individual mode.
        if let (Some(a), Some(b)) = (
            fit_subblock(&s0, 4, opts, |_| true),
            fit_subblock(&s1, 4, opts, |_| true),
        ) {
            let mut w = 0u64;
            w |= (a.q[0] as u64) << 60 | (b.q[0] as u64) << 56;
            w |= (a.q[1] as u64) << 52 | (b.q[1] as u64) << 48;
            w |= (a.q[2] as u64) << 44 | (b.q[2] as u64) << 40;
            w |= (a.table as u64) << 37 | (b.table as u64) << 34;
            w |= (flip as u64) << 32;
            w |= pack_indices(flip, [a.codes, b.codes]);
            consider(a.err + b.err, w.to_be_bytes());
        }
        // Differential mode: second colour within [-4, 3] of the first.
        if let Some(a) = fit_subblock(&s0, 5, opts, |_| true) {
            let q1 = a.q;
            let fits = move |q: [i32; 3]| (0..3).all(|c| (-4..=3).contains(&(q[c] - q1[c])));
            if let Some(b) = fit_subblock(&s1, 5, opts, fits) {
                let mut w = 0u64;
                for c in 0..3 {
                    let d = (b.q[c] - a.q[c]) as u64 & 7;
                    w |= (a.q[c] as u64) << (59 - 8 * c) | d << (56 - 8 * c);
                }
                w |= (a.table as u64) << 37 | (b.table as u64) << 34;
                w |= 1 << 33;
                w |= (flip as u64) << 32;
                w |= pack_indices(flip, [a.codes, b.codes]);
                consider(a.err + b.err, w.to_be_bytes());
            }
        }
    }
    if opts.etc2 {
        let blk = encode_planar(&rgb);
        consider(block_error(&rgb, &blk), blk);
    }
    best.map(|b| b.1).unwrap_or([0; 8])
}

/// Identify the mode of an ETC2 RGB block.
pub fn block_mode(b: &[u8; 8]) -> EtcMode {
    let w = u64::from_be_bytes(*b);
    if (w >> 33) & 1 == 0 {
        return EtcMode::Individual;
    }
    let r = ((w >> 59) & 31) as i32 + sext3((w >> 56) & 7);
    let g = ((w >> 51) & 31) as i32 + sext3((w >> 48) & 7);
    let bl = ((w >> 43) & 31) as i32 + sext3((w >> 40) & 7);
    if !(0..=31).contains(&r) {
        EtcMode::T
    } else if !(0..=31).contains(&g) {
        EtcMode::H
    } else if !(0..=31).contains(&bl) {
        EtcMode::Planar
    } else {
        EtcMode::Differential
    }
}

/// Decode an ETC2 RGB block to 16 RGBA pixels (row-major).
pub fn decode_block(b: &[u8; 8]) -> [[u8; 4]; 16] {
    let w = u64::from_be_bytes(*b);
    let s = b;
    let mut out = [[0u8, 0, 0, 255]; 16];
    let mode = block_mode(b);
    let idx = |x: usize, y: usize| -> usize {
        let j = x * 4 + y;
        ((((w >> (16 + j)) & 1) << 1) | ((w >> j) & 1)) as usize
    };
    match mode {
        EtcMode::Individual | EtcMode::Differential => {
            let flip = (w >> 32) & 1 == 1;
            let mut bases = [[0i32; 3]; 2];
            for c in 0..3 {
                let sh = 56 - 8 * c as u32;
                if mode == EtcMode::Individual {
                    bases[0][c] = ext4(((w >> (sh + 4)) & 15) as i32);
                    bases[1][c] = ext4(((w >> sh) & 15) as i32);
                } else {
                    let b5 = ((w >> (sh + 3)) & 31) as i32;
                    let d = sext3((w >> sh) & 7);
                    bases[0][c] = ext5(b5);
                    bases[1][c] = ext5(b5 + d);
                }
            }
            let tables = [((w >> 37) & 7) as usize, ((w >> 34) & 7) as usize];
            for y in 0..4 {
                for x in 0..4 {
                    let sub = if flip {
                        (y >= 2) as usize
                    } else {
                        (x >= 2) as usize
                    };
                    let m = MODIFIERS[tables[sub]];
                    let md = [m[0], m[1], -m[0], -m[1]][idx(x, y)];
                    let p = &mut out[y * 4 + x];
                    for c in 0..3 {
                        p[c] = clamp255(bases[sub][c] + md) as u8;
                    }
                }
            }
        }
        EtcMode::T | EtcMode::H => {
            let (c0, c1, d) = if mode == EtcMode::T {
                let c0 = [
                    ext4((((s[0] & 0x18) >> 1) | (s[0] & 0x3)) as i32),
                    ext4(((s[1] & 0xf0) >> 4) as i32),
                    ext4((s[1] & 0xf) as i32),
                ];
                let c1 = [
                    ext4(((s[2] & 0xf0) >> 4) as i32),
                    ext4((s[2] & 0xf) as i32),
                    ext4(((s[3] & 0xf0) >> 4) as i32),
                ];
                (
                    c0,
                    c1,
                    DISTANCES[(((s[3] & 0xc) >> 1) | (s[3] & 0x1)) as usize],
                )
            } else {
                let c0 = [
                    ext4(((s[0] & 0x78) >> 3) as i32),
                    ext4((((s[0] & 0x7) << 1) | ((s[1] & 0x10) >> 4)) as i32),
                    ext4(((s[1] & 0x8) | ((s[1] & 0x3) << 1) | ((s[2] & 0x80) >> 7)) as i32),
                ];
                let c1 = [
                    ext4(((s[2] & 0x78) >> 3) as i32),
                    ext4((((s[2] & 0x7) << 1) | ((s[3] & 0x80) >> 7)) as i32),
                    ext4(((s[3] & 0x78) >> 3) as i32),
                ];
                let v0 = (c0[0] << 16) | (c0[1] << 8) | c0[2];
                let v1 = (c1[0] << 16) | (c1[1] << 8) | c1[2];
                let di = ((s[3] & 0x4) | ((s[3] & 0x1) << 1)) as usize + (v0 >= v1) as usize;
                (c0, c1, DISTANCES[di])
            };
            let add =
                |c: [i32; 3], k: i32| [clamp255(c[0] + k), clamp255(c[1] + k), clamp255(c[2] + k)];
            let paint = if mode == EtcMode::T {
                [c0, add(c1, d), c1, add(c1, -d)]
            } else {
                [add(c0, d), add(c0, -d), add(c1, d), add(c1, -d)]
            };
            for y in 0..4 {
                for x in 0..4 {
                    let p = paint[idx(x, y)];
                    out[y * 4 + x] = [p[0] as u8, p[1] as u8, p[2] as u8, 255];
                }
            }
        }
        EtcMode::Planar => {
            let o = [
                ext6(((s[0] & 0x7e) >> 1) as i32),
                ext7((((s[0] & 0x1) << 6) | ((s[1] & 0x7e) >> 1)) as i32),
                ext6(
                    (((s[1] & 0x1) << 5)
                        | (s[2] & 0x18)
                        | ((s[2] & 0x3) << 1)
                        | ((s[3] & 0x80) >> 7)) as i32,
                ),
            ];
            let h = [
                ext6((((s[3] & 0x7c) >> 1) | (s[3] & 0x1)) as i32),
                ext7(((s[4] & 0xfe) >> 1) as i32),
                ext6((((s[4] & 0x1) << 5) | ((s[5] & 0xf8) >> 3)) as i32),
            ];
            let v = [
                ext6((((s[5] & 0x7) << 3) | ((s[6] & 0xe0) >> 5)) as i32),
                ext7((((s[6] & 0x1f) << 2) | ((s[7] & 0xc0) >> 6)) as i32),
                ext6((s[7] & 0x3f) as i32),
            ];
            for y in 0..4i32 {
                for x in 0..4i32 {
                    let p = &mut out[(y * 4 + x) as usize];
                    for c in 0..3 {
                        p[c] = clamp255((x * (h[c] - o[c]) + y * (v[c] - o[c]) + 4 * o[c] + 2) >> 2)
                            as u8;
                    }
                }
            }
        }
    }
    out
}

/// Per-mode block counts.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ModeStats {
    pub individual: usize,
    pub differential: usize,
    pub t: usize,
    pub h: usize,
    pub planar: usize,
}

impl ModeStats {
    pub fn add(&mut self, m: EtcMode) {
        match m {
            EtcMode::Individual => self.individual += 1,
            EtcMode::Differential => self.differential += 1,
            EtcMode::T => self.t += 1,
            EtcMode::H => self.h += 1,
            EtcMode::Planar => self.planar += 1,
        }
    }
}

/// Encode an image into ETC blocks (row-major block order).
pub fn encode_image(img: &Rgba8, opts: EtcOptions) -> Vec<u8> {
    let bw = img.width.div_ceil(4);
    let bh = img.height.div_ceil(4);
    let row_bytes = bw as usize * 8;
    let mut out = vec![0u8; row_bytes * bh as usize];
    let encode_row = |(by, row): (usize, &mut [u8])| {
        let mut px = [[0u8; 4]; 16];
        for bx in 0..bw {
            img.block4x4(bx, by as u32, &mut px);
            let o = bx as usize * 8;
            row[o..o + 8].copy_from_slice(&encode_block(&px, opts));
        }
    };
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        out.par_chunks_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    }
    #[cfg(not(feature = "parallel"))]
    out.chunks_mut(row_bytes).enumerate().for_each(encode_row);
    out
}

pub fn decode_image(data: &[u8], width: u32, height: u32) -> Result<(Rgba8, ModeStats)> {
    let bw = width.div_ceil(4);
    let bh = height.div_ceil(4);
    if data.len() < (bw * bh) as usize * 8 {
        return Err(A3dError::invalid("ETC data too short for image size"));
    }
    let mut img = Rgba8::new(width, height);
    let mut stats = ModeStats::default();
    for by in 0..bh {
        for bx in 0..bw {
            let o = (by * bw + bx) as usize * 8;
            let mut blk = [0u8; 8];
            blk.copy_from_slice(&data[o..o + 8]);
            stats.add(block_mode(&blk));
            let px = decode_block(&blk);
            for y in 0..4 {
                for x in 0..4 {
                    let (ix, iy) = (bx * 4 + x, by * 4 + y);
                    if ix < width && iy < height {
                        img.set(ix, iy, px[(y * 4 + x) as usize]);
                    }
                }
            }
        }
    }
    Ok((img, stats))
}

const KTX1_ID: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x31, 0x31, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

/// Write a single-level KTX 1.1 file.
pub fn write_ktx1(width: u32, height: u32, internal_format: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(68 + data.len());
    out.extend_from_slice(&KTX1_ID);
    for v in [
        0x0403_0201u32,
        0,
        1,
        0,
        internal_format,
        0x1907, // GL_RGB
        width,
        height,
        0,
        0,
        1,
        1,
        0,
        data.len() as u32,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(data);
    out
}

/// Parse a KTX 1.1 file with one ETC level. Returns (w, h, glInternalFormat, data).
pub fn read_ktx1(bytes: &[u8]) -> Result<(u32, u32, u32, &[u8])> {
    if bytes.len() < 68 || bytes[0..12] != KTX1_ID {
        return Err(A3dError::parse("KTX", "bad identifier or short header"));
    }
    let rd = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    if rd(12) != 0x0403_0201 {
        return Err(A3dError::parse(
            "KTX",
            "big-endian KTX files are not supported",
        ));
    }
    let fmt = rd(28);
    if fmt != GL_ETC1_RGB8 && fmt != GL_COMPRESSED_RGB8_ETC2 {
        return Err(A3dError::parse(
            "KTX",
            format!("glInternalFormat {fmt:#x} is not ETC1/ETC2 RGB"),
        ));
    }
    let (w, h) = (rd(36), rd(40));
    let kvd = rd(60) as usize;
    let off = 64 + kvd;
    if bytes.len() < off + 4 {
        return Err(A3dError::parse("KTX", "truncated before imageSize"));
    }
    let size = rd(off) as usize;
    let need = (w.div_ceil(4) * h.div_ceil(4)) as usize * 8;
    if size < need || bytes.len() < off + 4 + need {
        return Err(A3dError::parse(
            "KTX",
            format!("image data {size} < {need} bytes"),
        ));
    }
    Ok((w, h, fmt, &bytes[off + 4..off + 4 + need]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{quality, Rng};

    #[test]
    fn flat_block_is_near_exact() {
        let px = [[100u8, 150, 200, 255]; 16];
        let b = encode_block(&px, EtcOptions::default());
        let d = decode_block(&b);
        for p in d {
            for c in 0..3 {
                assert!((p[c] as i32 - px[0][c] as i32).abs() <= 4, "{p:?}");
            }
        }
    }

    #[test]
    fn planar_roundtrip_bits() {
        let o = [10, 100, 33];
        let h = [63, 0, 1];
        let v = [5, 127, 62];
        let b = pack_planar(o, h, v);
        assert_eq!(block_mode(&b), EtcMode::Planar);
        let d = decode_block(&b);
        assert_eq!(d[0][0] as i32, ext6(10));
        assert_eq!(d[0][1] as i32, ext7(100));
        assert_eq!(d[0][2] as i32, ext6(33));
        // Check every steering-bit combination survives.
        let mut rng = Rng::new(9);
        for _ in 0..500 {
            let r = |m: usize, rng: &mut Rng| rng.below(m) as i32;
            let o = [r(64, &mut rng), r(128, &mut rng), r(64, &mut rng)];
            let h = [r(64, &mut rng), r(128, &mut rng), r(64, &mut rng)];
            let v = [r(64, &mut rng), r(128, &mut rng), r(64, &mut rng)];
            let b = pack_planar(o, h, v);
            assert_eq!(block_mode(&b), EtcMode::Planar);
            let d = decode_block(&b);
            assert_eq!(d[0][1] as i32, ext7(o[1]));
            assert_eq!(d[0][2] as i32, ext6(o[2]));
        }
    }

    #[test]
    fn gradient_image_quality_and_ktx() {
        let mut img = Rgba8::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                img.set(x, y, [(x * 16) as u8, (y * 16) as u8, 128, 255]);
            }
        }
        let enc = encode_image(&img, EtcOptions::default());
        let ktx = write_ktx1(16, 16, GL_COMPRESSED_RGB8_ETC2, &enc);
        let (w, h, f, data) = read_ktx1(&ktx).unwrap();
        assert_eq!((w, h, f), (16, 16, GL_COMPRESSED_RGB8_ETC2));
        let (dec, stats) = decode_image(data, w, h).unwrap();
        assert!(quality(&img, &dec).unwrap().psnr_rgb > 35.0);
        assert!(stats.planar > 0, "smooth gradients should pick planar");
        // ETC1-only mode never emits planar blocks.
        let enc1 = encode_image(
            &img,
            EtcOptions {
                etc2: false,
                ..Default::default()
            },
        );
        let (_, s1) = decode_image(&enc1, 16, 16).unwrap();
        assert_eq!(s1.planar, 0);
    }

    #[test]
    fn bounded_search_matches_reference() {
        let mut rng = Rng::new(11);
        for n in 0..400 {
            let mut px = [[0i32; 3]; 8];
            let spread = [4, 40, 256][n % 3];
            let base = rng.below(256 - spread.min(255)) as i32;
            for p in &mut px {
                for c in p.iter_mut() {
                    *c = base + rng.below(spread) as i32;
                }
            }
            for bits in [4, 5] {
                let a = fit_subblock_fast(&px, bits, true, |_| true).unwrap();
                let b = fit_subblock_reference(&px, bits, true, |_| true).unwrap();
                assert_eq!(
                    (a.q, a.table, a.err, a.codes),
                    (b.q, b.table, b.err, b.codes)
                );
                // Constrained search (differential second colour).
                let c = b.q;
                let near = move |q: [i32; 3]| (0..3).all(|k| (q[k] - c[k] + 2).abs() <= 1);
                let a = fit_subblock_fast(&px, bits, true, near).map(|f| (f.q, f.table, f.err));
                let b =
                    fit_subblock_reference(&px, bits, true, near).map(|f| (f.q, f.table, f.err));
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn t_mode_decodes() {
        // R5 = 31, dR = +3 → overflow → T mode.
        let mut w: u64 = (31u64 << 59) | (3u64 << 56) | (1 << 33);
        w |= 0xFFFF_FFFF; // all indices 3
        let d = decode_block(&w.to_be_bytes());
        assert_eq!(block_mode(&w.to_be_bytes()), EtcMode::T);
        assert_eq!(d[0][3], 255);
    }
}
