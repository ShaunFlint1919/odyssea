//! BC1 (DXT1) and BC3 (DXT5) block compression: range-fit and cluster-fit
//! colour encoders, an alpha-block encoder, decoders and a DDS container.
//!
//! The cluster fit follows Simon Brown's squish idea: sort the 16 pixels
//! along the principal axis, try every ordered split into 4 clusters and
//! solve the 2-endpoint least-squares problem for each. All partition sums
//! use integer weights ×3, so the search is exact and deterministic.

use crate::common::{A3dError, Result, Rgba8};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum BcFormat {
    Bc1,
    Bc3,
}

impl BcFormat {
    pub fn block_bytes(self) -> usize {
        match self {
            BcFormat::Bc1 => 8,
            BcFormat::Bc3 => 16,
        }
    }
    pub fn fourcc(self) -> &'static [u8; 4] {
        match self {
            BcFormat::Bc1 => b"DXT1",
            BcFormat::Bc3 => b"DXT5",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Method {
    Range,
    Cluster,
    /// Same result as `Cluster`, using the unoptimised search (benchmarks).
    ClusterReference,
}

pub type Block = [[u8; 4]; 16];

#[inline]
fn to565(r: i32, g: i32, b: i32) -> u16 {
    let r5 = ((r.clamp(0, 255) * 31 + 127) / 255) as u16;
    let g6 = ((g.clamp(0, 255) * 63 + 127) / 255) as u16;
    let b5 = ((b.clamp(0, 255) * 31 + 127) / 255) as u16;
    (r5 << 11) | (g6 << 5) | b5
}

#[inline]
pub fn expand565(c: u16) -> [i32; 3] {
    let r = ((c >> 11) & 31) as i32;
    let g = ((c >> 5) & 63) as i32;
    let b = (c & 31) as i32;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

/// Decoder palette for endpoints `c0`, `c1`.
#[inline]
pub fn palette(c0: u16, c1: u16, four: bool) -> [[i32; 3]; 4] {
    let a = expand565(c0);
    let b = expand565(c1);
    let mut p = [a, b, [0; 3], [0; 3]];
    for c in 0..3 {
        if four {
            p[2][c] = (2 * a[c] + b[c] + 1) / 3;
            p[3][c] = (a[c] + 2 * b[c] + 1) / 3;
        } else {
            p[2][c] = (a[c] + b[c] + 1) / 2;
        }
    }
    p
}

#[inline]
fn dist2(a: [i32; 3], b: [i32; 3]) -> i32 {
    let d0 = a[0] - b[0];
    let d1 = a[1] - b[1];
    let d2 = a[2] - b[2];
    d0 * d0 + d1 * d1 + d2 * d2
}

/// Assign best indices for fixed endpoints. Returns (indices, sse).
/// In 3-colour mode, pixels with `transparent[i]` get index 3.
#[inline]
fn fit_indices(
    rgb: &[[i32; 3]; 16],
    transparent: Option<&[bool; 16]>,
    c0: u16,
    c1: u16,
    four: bool,
) -> (u32, i64) {
    let pal = palette(c0, c1, four);
    let n = if four { 4 } else { 3 };
    let mut idx = 0u32;
    let mut err = 0i64;
    for i in 0..16 {
        if let Some(t) = transparent {
            if t[i] {
                idx |= 3 << (2 * i);
                continue;
            }
        }
        let mut best = i32::MAX;
        let mut bi = 0;
        for (k, p) in pal.iter().enumerate().take(n) {
            let d = dist2(rgb[i], *p);
            if d < best {
                best = d;
                bi = k as u32;
            }
        }
        idx |= bi << (2 * i);
        err += best as i64;
    }
    (idx, err)
}

/// Principal axis of the colour distribution (power iteration).
fn principal_axis(rgb: &[[i32; 3]; 16], mask: &[bool; 16]) -> ([f32; 3], [f32; 3]) {
    let mut n = 0f32;
    let mut mean = [0f32; 3];
    for i in 0..16 {
        if mask[i] {
            n += 1.0;
            for c in 0..3 {
                mean[c] += rgb[i][c] as f32;
            }
        }
    }
    if n == 0.0 {
        return ([0.0; 3], [0.577, 0.577, 0.577]);
    }
    for m in &mut mean {
        *m /= n;
    }
    let mut cov = [0f32; 6];
    for i in 0..16 {
        if !mask[i] {
            continue;
        }
        let d = [
            rgb[i][0] as f32 - mean[0],
            rgb[i][1] as f32 - mean[1],
            rgb[i][2] as f32 - mean[2],
        ];
        cov[0] += d[0] * d[0];
        cov[1] += d[0] * d[1];
        cov[2] += d[0] * d[2];
        cov[3] += d[1] * d[1];
        cov[4] += d[1] * d[2];
        cov[5] += d[2] * d[2];
    }
    let mut v = [1.0f32, 1.0, 1.0];
    for _ in 0..8 {
        let x = [
            cov[0] * v[0] + cov[1] * v[1] + cov[2] * v[2],
            cov[1] * v[0] + cov[3] * v[1] + cov[4] * v[2],
            cov[2] * v[0] + cov[4] * v[1] + cov[5] * v[2],
        ];
        let m = x[0].abs().max(x[1].abs()).max(x[2].abs());
        if m <= 1e-12 {
            return (mean, [0.577, 0.577, 0.577]);
        }
        v = [x[0] / m, x[1] / m, x[2] / m];
    }
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (mean, [v[0] / l, v[1] / l, v[2] / l])
}

/// Endpoints from the extent of the pixels along the principal axis.
fn range_endpoints(rgb: &[[i32; 3]; 16], mask: &[bool; 16]) -> (u16, u16) {
    let (mean, axis) = principal_axis(rgb, mask);
    let mut tmin = f32::MAX;
    let mut tmax = f32::MIN;
    for i in 0..16 {
        if mask[i] {
            let t = (rgb[i][0] as f32 - mean[0]) * axis[0]
                + (rgb[i][1] as f32 - mean[1]) * axis[1]
                + (rgb[i][2] as f32 - mean[2]) * axis[2];
            tmin = tmin.min(t);
            tmax = tmax.max(t);
        }
    }
    if tmin > tmax {
        return (0, 0);
    }
    let e = |t: f32| {
        to565(
            (mean[0] + axis[0] * t).round() as i32,
            (mean[1] + axis[1] * t).round() as i32,
            (mean[2] + axis[2] * t).round() as i32,
        )
    };
    (e(tmax), e(tmin))
}

/// Sort pixel indices by projection onto the principal axis.
fn axis_order(rgb: &[[i32; 3]; 16]) -> [u8; 16] {
    let (_, axis) = principal_axis(rgb, &[true; 16]);
    let mut keys = [(0f32, 0u8); 16];
    for i in 0..16 {
        let t =
            rgb[i][0] as f32 * axis[0] + rgb[i][1] as f32 * axis[1] + rgb[i][2] as f32 * axis[2];
        keys[i] = (t, i as u8);
    }
    // Insertion sort: 16 elements, stable, deterministic tie-break by index.
    for i in 1..16 {
        let k = keys[i];
        let mut j = i;
        while j > 0 && (keys[j - 1].0 > k.0 || (keys[j - 1].0 == k.0 && keys[j - 1].1 > k.1)) {
            keys[j] = keys[j - 1];
            j -= 1;
        }
        keys[j] = k;
    }
    let mut o = [0u8; 16];
    for i in 0..16 {
        o[i] = keys[i].1;
    }
    o
}

/// Quantise 0..255 to 5/6 bits exactly like `to565`, and expand back.
const fn quant_table(bits: u32) -> ([u8; 256], [u8; 256]) {
    let max = (1u32 << bits) - 1;
    let mut q = [0u8; 256];
    let mut e = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let v = (i as u32 * max + 127) / 255;
        q[i] = v as u8;
        e[i] = if bits == 5 {
            (v << 3) | (v >> 2)
        } else {
            (v << 2) | (v >> 4)
        } as u8;
        i += 1;
    }
    (q, e)
}
const Q5: ([u8; 256], [u8; 256]) = quant_table(5);
const Q6: ([u8; 256], [u8; 256]) = quant_table(6);

/// Constants of one ordered 4-cluster split; they depend only on the
/// cluster sizes, so they are shared by every block.
#[derive(Clone, Copy)]
struct Partition {
    i: u8,
    j: u8,
    k: u8,
    a2: i32,
    ab: i32,
    b2: i32,
    det: i64,
    inv: f32,
}

fn partitions() -> &'static [Partition] {
    static TABLE: std::sync::OnceLock<Vec<Partition>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut v = Vec::with_capacity(969);
        for i in 0..=16i32 {
            for j in i..=16 {
                for k in j..=16 {
                    let n = [i, j - i, k - j, 16 - k];
                    // Integer weights (x3): alpha = 3,2,1,0 ; beta = 0,1,2,3.
                    let a2 = 9 * n[0] + 4 * n[1] + n[2];
                    let ab = 2 * n[1] + 2 * n[2];
                    let b2 = n[1] + 4 * n[2] + 9 * n[3];
                    let det = a2 as i64 * b2 as i64 - ab as i64 * ab as i64;
                    if det != 0 {
                        v.push(Partition {
                            i: i as u8,
                            j: j as u8,
                            k: k as u8,
                            a2,
                            ab,
                            b2,
                            det,
                            inv: 3.0 / det as f32,
                        });
                    }
                }
            }
        }
        v
    })
}

/// `v.round() as i32` (half away from zero) without the libm call that
/// `f32::round` compiles to on baseline x86-64. Clamping to [-1, 256]
/// first keeps the result identical after the later clamp to 0..=255
/// (NaN stays NaN and maps to 0, like `round`).
#[inline(always)]
fn round_i32(v: f32) -> i32 {
    let v = v.clamp(-1.0, 256.0);
    let t = v as i32; // truncates toward zero
    let f = v - t as f32; // exact fractional part
    t + (f >= 0.5) as i32 - (f <= -0.5) as i32
}

#[inline(always)]
fn quant_channel(v: f32, c: usize) -> (u16, i32) {
    let x = round_i32(v).clamp(0, 255) as usize;
    if c == 1 {
        (Q6.0[x] as u16, Q6.1[x] as i32)
    } else {
        (Q5.0[x] as u16, Q5.1[x] as i32)
    }
}

/// Exhaustive cluster fit over all ordered 4-cluster partitions of the
/// pixels sorted along the principal axis. Per partition the least-squares
/// sums come from prefix sums: with integer weights, Xa = P[i]+P[j]+P[k]
/// and Xb = 3*P[16] - Xa, so each split costs O(1).
fn cluster_endpoints(rgb: &[[i32; 3]; 16]) -> (u16, u16) {
    let order = axis_order(rgb);
    let mut pre = [[0i32; 3]; 17];
    for t in 0..16 {
        let p = rgb[order[t] as usize];
        for c in 0..3 {
            pre[t + 1][c] = pre[t][c] + p[c];
        }
    }
    let total3 = [3 * pre[16][0], 3 * pre[16][1], 3 * pre[16][2]];
    let parts = partitions();
    // Pass 1: exact integer lower bound of every split. The continuous
    // least-squares minimum of the split's quadratic form is -9*num/det;
    // quantised endpoints can only do worse.
    let mut num = [0i64; 969];
    let mut seed = 0usize;
    for (idx, p) in parts.iter().enumerate() {
        let (pi, pj, pk) = (&pre[p.i as usize], &pre[p.j as usize], &pre[p.k as usize]);
        let mut n = 0i64;
        for c in 0..3 {
            let a = (pi[c] + pj[c] + pk[c]) as i64;
            let b = total3[c] as i64 - a;
            n += p.b2 as i64 * a * a - 2 * p.ab as i64 * a * b + p.a2 as i64 * b * b;
        }
        num[idx] = n;
        // argmin of -9*n/det  <=>  argmax of n/det (det > 0).
        if n * parts[seed].det > num[seed] * p.det {
            seed = idx;
        }
    }
    let eval = |p: &Partition| -> (u16, u16, i32) {
        let (pi, pj, pk) = (&pre[p.i as usize], &pre[p.j as usize], &pre[p.k as usize]);
        let mut qa = 0u16;
        let mut qb = 0u16;
        let mut e = 0i32;
        for c in 0..3 {
            let xa = pi[c] + pj[c] + pk[c];
            let xb = total3[c] - xa;
            let a = (p.b2 * xa - p.ab * xb) as f32 * p.inv;
            let b = (p.a2 * xb - p.ab * xa) as f32 * p.inv;
            let (qac, ea) = quant_channel(a, c);
            let (qbc, eb) = quant_channel(b, c);
            let sh = [11, 5, 0][c];
            qa |= qac << sh;
            qb |= qbc << sh;
            e += p.a2 * ea * ea + 2 * p.ab * ea * eb + p.b2 * eb * eb - 6 * (ea * xa + eb * xb);
        }
        (qa, qb, e)
    };
    // Pass 2: the most promising split first, then all others in
    // enumeration order; ties resolve to the lower index, which reproduces
    // the first-strict-minimum of a plain sequential scan.
    let s0 = eval(&parts[seed]);
    let mut best = (s0.0, s0.1, s0.2, seed);
    for (idx, p) in parts.iter().enumerate() {
        if idx == seed || -9 * num[idx] > best.2 as i64 * p.det {
            continue;
        }
        let (qa, qb, e) = eval(p);
        if e < best.2 || (e == best.2 && idx < best.3) {
            best = (qa, qb, e, idx);
        }
    }
    (best.0, best.1)
}

/// Encode the colour half of a block in forced 4-colour mode.
fn encode_color4(rgb: &[[i32; 3]; 16], method: Method) -> (u16, u16, u32, i64) {
    let finalize = |mut c0: u16, mut c1: u16| {
        if c0 < c1 {
            std::mem::swap(&mut c0, &mut c1);
        }
        let (idx, err) = fit_indices(rgb, None, c0, c1, true);
        (c0, c1, idx, err)
    };
    let (r0, r1) = range_endpoints(rgb, &[true; 16]);
    let mut best = finalize(r0, r1);
    if method != Method::Range && best.3 > 0 {
        let (c0, c1) = if method == Method::Cluster {
            cluster_endpoints(rgb)
        } else {
            cluster_reference(rgb)
        };
        let cand = finalize(c0, c1);
        if cand.3 < best.3 {
            best = cand;
        }
    }
    // c0 == c1 decodes as 3-colour mode; the palette entry 0 is still exact.
    if best.0 == best.1 {
        best.2 = 0;
    }
    best
}

fn split_rgb(px: &Block) -> [[i32; 3]; 16] {
    let mut rgb = [[0i32; 3]; 16];
    for i in 0..16 {
        rgb[i] = [px[i][0] as i32, px[i][1] as i32, px[i][2] as i32];
    }
    rgb
}

fn write_color(out: &mut [u8], c0: u16, c1: u16, idx: u32) {
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&idx.to_le_bytes());
}

/// Encode one BC1 block. Pixels with alpha < 128 use 3-colour+transparent mode.
pub fn encode_bc1_block(px: &Block, method: Method, out: &mut [u8]) {
    let rgb = split_rgb(px);
    let mut transparent = [false; 16];
    let mut any_t = false;
    for i in 0..16 {
        transparent[i] = px[i][3] < 128;
        any_t |= transparent[i];
    }
    if !any_t {
        let (c0, c1, idx, _) = encode_color4(&rgb, method);
        write_color(out, c0, c1, idx);
        return;
    }
    let mut opaque = [false; 16];
    for i in 0..16 {
        opaque[i] = !transparent[i];
    }
    let (mut c0, mut c1) = range_endpoints(&rgb, &opaque);
    if c0 > c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let (idx, _) = fit_indices(&rgb, Some(&transparent), c0, c1, false);
    write_color(out, c0, c1, idx);
}

/// Alpha palette for BC3/BC4 endpoints.
#[inline]
pub fn alpha_palette(a0: u8, a1: u8) -> [i32; 8] {
    let (a, b) = (a0 as i32, a1 as i32);
    let mut p = [a, b, 0, 0, 0, 0, 0, 0];
    if a0 > a1 {
        for i in 1..7 {
            p[i + 1] = ((7 - i as i32) * a + i as i32 * b + 3) / 7;
        }
    } else {
        for i in 1..5 {
            p[i + 1] = ((5 - i as i32) * a + i as i32 * b + 2) / 5;
        }
        p[6] = 0;
        p[7] = 255;
    }
    p
}

fn fit_alpha(alpha: &[u8; 16], a0: u8, a1: u8) -> (u64, i64) {
    let pal = alpha_palette(a0, a1);
    let mut bits = 0u64;
    let mut err = 0i64;
    for i in 0..16 {
        let mut best = i32::MAX;
        let mut bi = 0u64;
        for (k, &p) in pal.iter().enumerate() {
            let d = (alpha[i] as i32 - p).abs();
            if d < best {
                best = d;
                bi = k as u64;
            }
        }
        bits |= bi << (3 * i);
        err += (best * best) as i64;
    }
    (bits, err)
}

/// Encode a BC3 alpha block (8 bytes), trying both interpolation modes.
pub fn encode_alpha_block(alpha: &[u8; 16], out: &mut [u8]) {
    let mn = *alpha.iter().min().unwrap_or(&0);
    let mx = *alpha.iter().max().unwrap_or(&0);
    let (a0, a1) = (mx, mn);
    let mut best = (a0, a1, fit_alpha(alpha, a0, a1));
    // 6-value mode: endpoints span only the non-extreme values.
    let mut lo = 255u8;
    let mut hi = 0u8;
    for &a in alpha {
        if a != 0 && a != 255 {
            lo = lo.min(a);
            hi = hi.max(a);
        }
    }
    if lo <= hi {
        let cand = fit_alpha(alpha, lo, hi);
        if cand.1 < best.2 .1 {
            best = (lo, hi, cand);
        }
    }
    out[0] = best.0;
    out[1] = best.1;
    out[2..8].copy_from_slice(&best.2 .0.to_le_bytes()[..6]);
}

pub fn encode_bc3_block(px: &Block, method: Method, out: &mut [u8]) {
    let mut alpha = [0u8; 16];
    for i in 0..16 {
        alpha[i] = px[i][3];
    }
    encode_alpha_block(&alpha, &mut out[0..8]);
    let rgb = split_rgb(px);
    let (c0, c1, idx, _) = encode_color4(&rgb, method);
    write_color(&mut out[8..16], c0, c1, idx);
}

/// Decode an 8-byte colour block. `bc1` selects BC1 3-colour semantics.
pub fn decode_color_block(b: &[u8], bc1: bool, out: &mut Block) {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let four = !bc1 || c0 > c1;
    let pal = palette(c0, c1, four);
    for (i, o) in out.iter_mut().enumerate() {
        let k = ((idx >> (2 * i)) & 3) as usize;
        if !four && k == 3 {
            *o = [0, 0, 0, 0];
        } else {
            *o = [pal[k][0] as u8, pal[k][1] as u8, pal[k][2] as u8, 255];
        }
    }
}

pub fn decode_alpha_block(b: &[u8], out: &mut Block) {
    let pal = alpha_palette(b[0], b[1]);
    let mut bits = [0u8; 8];
    bits[..6].copy_from_slice(&b[2..8]);
    let bits = u64::from_le_bytes(bits);
    for (i, o) in out.iter_mut().enumerate() {
        o[3] = pal[((bits >> (3 * i)) & 7) as usize] as u8;
    }
}

fn encode_block(px: &Block, fmt: BcFormat, method: Method, out: &mut [u8]) {
    match fmt {
        BcFormat::Bc1 => encode_bc1_block(px, method, out),
        BcFormat::Bc3 => encode_bc3_block(px, method, out),
    }
}

/// Encode a whole image (edges padded by clamping). Rows of blocks are
/// encoded in parallel; the output is independent of thread count.
pub fn encode_image(img: &Rgba8, fmt: BcFormat, method: Method) -> Vec<u8> {
    let bw = img.width.div_ceil(4);
    let bh = img.height.div_ceil(4);
    let bb = fmt.block_bytes();
    let row_bytes = bw as usize * bb;
    let mut out = vec![0u8; row_bytes * bh as usize];
    let encode_row = |(by, row): (usize, &mut [u8])| {
        let mut px = [[0u8; 4]; 16];
        for bx in 0..bw {
            img.block4x4(bx, by as u32, &mut px);
            let o = bx as usize * bb;
            encode_block(&px, fmt, method, &mut row[o..o + bb]);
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

pub fn decode_image(data: &[u8], width: u32, height: u32, fmt: BcFormat) -> Result<Rgba8> {
    let bw = width.div_ceil(4);
    let bh = height.div_ceil(4);
    let bb = fmt.block_bytes();
    if data.len() < (bw * bh) as usize * bb {
        return Err(A3dError::invalid(
            "compressed data too short for image size",
        ));
    }
    let mut img = Rgba8::new(width, height);
    let mut px = [[0u8; 4]; 16];
    for by in 0..bh {
        for bx in 0..bw {
            let o = (by * bw + bx) as usize * bb;
            match fmt {
                BcFormat::Bc1 => decode_color_block(&data[o..o + 8], true, &mut px),
                BcFormat::Bc3 => {
                    decode_color_block(&data[o + 8..o + 16], false, &mut px);
                    decode_alpha_block(&data[o..o + 8], &mut px);
                }
            }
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
    Ok(img)
}

/// Write a single-level DDS file with a DXT1/DXT5 FourCC.
pub fn write_dds(width: u32, height: u32, fmt: BcFormat, data: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 128];
    let put = |h: &mut Vec<u8>, o: usize, v: u32| h[o..o + 4].copy_from_slice(&v.to_le_bytes());
    h[0..4].copy_from_slice(b"DDS ");
    put(&mut h, 4, 124);
    put(&mut h, 8, 0x1 | 0x2 | 0x4 | 0x1000 | 0x80000);
    put(&mut h, 12, height);
    put(&mut h, 16, width);
    put(&mut h, 20, data.len() as u32);
    put(&mut h, 28, 1);
    put(&mut h, 76, 32);
    put(&mut h, 80, 0x4);
    h[84..88].copy_from_slice(fmt.fourcc());
    put(&mut h, 108, 0x1000);
    h.extend_from_slice(data);
    h
}

/// Parse a DDS written by `write_dds` (or any DXT1/DXT5 DDS).
pub fn read_dds(bytes: &[u8]) -> Result<(u32, u32, BcFormat, &[u8])> {
    if bytes.len() < 128 || &bytes[0..4] != b"DDS " {
        return Err(A3dError::parse(
            "DDS",
            "missing 'DDS ' magic or short header",
        ));
    }
    let rd = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    if rd(4) != 124 || rd(76) != 32 {
        return Err(A3dError::parse("DDS", "bad header/pixel-format size"));
    }
    let fmt = match &bytes[84..88] {
        b"DXT1" => BcFormat::Bc1,
        b"DXT5" => BcFormat::Bc3,
        other => {
            return Err(A3dError::parse(
                "DDS",
                format!("unsupported FourCC {:?}", String::from_utf8_lossy(other)),
            ))
        }
    };
    let (h, w) = (rd(12), rd(16));
    let need = (w.div_ceil(4) * h.div_ceil(4)) as usize * fmt.block_bytes();
    if bytes.len() < 128 + need {
        return Err(A3dError::parse(
            "DDS",
            format!("payload {} < {need} bytes", bytes.len() - 128),
        ));
    }
    Ok((w, h, fmt, &bytes[128..128 + need]))
}

/// Solve one partition from explicit cluster counts and sums (reference path).
fn solve_partition(n: [i32; 4], s: [[i32; 3]; 4]) -> Option<(u16, u16, i64)> {
    // Integer weights (×3): alpha = 3,2,1,0 ; beta = 0,1,2,3.
    let a2 = 9 * n[0] + 4 * n[1] + n[2];
    let ab = 2 * n[1] + 2 * n[2];
    let b2 = n[1] + 4 * n[2] + 9 * n[3];
    let det = a2 as i64 * b2 as i64 - ab as i64 * ab as i64;
    if det == 0 {
        return None;
    }
    let mut xa = [0i32; 3];
    let mut xb = [0i32; 3];
    for c in 0..3 {
        xa[c] = 3 * s[0][c] + 2 * s[1][c] + s[2][c];
        xb[c] = s[1][c] + 2 * s[2][c] + 3 * s[3][c];
    }
    let inv = 3.0 / det as f32;
    let mut ea = [0i32; 3];
    let mut eb = [0i32; 3];
    for c in 0..3 {
        let a = (b2 as i64 * xa[c] as i64 - ab as i64 * xb[c] as i64) as f32 * inv;
        let b = (a2 as i64 * xb[c] as i64 - ab as i64 * xa[c] as i64) as f32 * inv;
        ea[c] = a.round() as i32;
        eb[c] = b.round() as i32;
    }
    let qa = to565(ea[0], ea[1], ea[2]);
    let qb = to565(eb[0], eb[1], eb[2]);
    let pa = expand565(qa);
    let pb = expand565(qb);
    let mut e = 0i64;
    for c in 0..3 {
        let (a, b) = (pa[c] as i64, pb[c] as i64);
        e += a2 as i64 * a * a + 2 * ab as i64 * a * b + b2 as i64 * b * b
            - 6 * (a * xa[c] as i64 + b * xb[c] as i64);
    }
    Some((qa, qb, e))
}

/// Pre-optimisation cluster fit (`Method::ClusterReference`): recomputes
/// every partition's sums from scratch and solves it independently. Kept as
/// the benchmark baseline and as the oracle for the optimised search.
fn cluster_reference(rgb: &[[i32; 3]; 16]) -> (u16, u16) {
    let order = axis_order(rgb);
    let mut best = (0u16, 0u16, i64::MAX);
    for i in 0..=16usize {
        for j in i..=16usize {
            for k in j..=16usize {
                let mut n = [0i32; 4];
                let mut s = [[0i32; 3]; 4];
                for (t, &o) in order.iter().enumerate() {
                    let cl = if t < i {
                        0
                    } else if t < j {
                        1
                    } else if t < k {
                        2
                    } else {
                        3
                    };
                    n[cl] += 1;
                    for c in 0..3 {
                        s[cl][c] += rgb[o as usize][c];
                    }
                }
                if let Some((a, b, e)) = solve_partition(n, s) {
                    if e < best.2 {
                        best = (a, b, e);
                    }
                }
            }
        }
    }
    (best.0, best.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{quality, Rng};

    fn test_image(seed: u64) -> Rgba8 {
        let mut rng = Rng::new(seed);
        let mut img = Rgba8::new(32, 32);
        for y in 0..32 {
            for x in 0..32 {
                let n = (rng.f32() * 20.0) as u32;
                img.set(
                    x,
                    y,
                    [
                        (x * 8 + n) as u8,
                        (y * 8) as u8,
                        ((x + y) * 4) as u8,
                        (x * 8) as u8,
                    ],
                );
            }
        }
        img
    }

    /// Evaluate one cluster partition given exact integer sums. Returns the
    /// quantised endpoints and the scaled error (×9, minus a constant).
    #[test]
    fn cluster_matches_reference_and_beats_range() {
        let mut rng = Rng::new(3);
        let mut range_err = 0i64;
        let mut cluster_err = 0i64;
        for n in 0..600 {
            // Uniform noise, mid spread and near-flat blocks (many ties).
            let spread = [256usize, 40, 3][n % 3];
            let base = rng.below(257 - spread) as i32;
            let mut rgb = [[0i32; 3]; 16];
            for p in &mut rgb {
                *p = [
                    base + rng.below(spread) as i32,
                    base + rng.below(spread) as i32,
                    base + rng.below(spread) as i32,
                ];
            }
            assert_eq!(cluster_endpoints(&rgb), cluster_reference(&rgb));
            range_err += encode_color4(&rgb, Method::Range).3;
            cluster_err += encode_color4(&rgb, Method::Cluster).3;
        }
        assert!(cluster_err <= range_err);
    }

    #[test]
    fn fast_round_matches_std() {
        let mut rng = Rng::new(17);
        let specials = [
            0.5f32,
            -0.5,
            1.5,
            2.5,
            0.49999997,
            -0.49999997,
            254.5,
            255.5,
            -1.5,
            1e9,
            -1e9,
            f32::NAN,
        ];
        for &v in &specials {
            assert_eq!(
                round_i32(v).clamp(0, 255),
                (v.round() as i32).clamp(0, 255),
                "{v}"
            );
        }
        for _ in 0..100_000 {
            let v = rng.f32() * 300.0 - 20.0;
            assert_eq!(
                round_i32(v).clamp(0, 255),
                (v.round() as i32).clamp(0, 255),
                "{v}"
            );
        }
    }

    #[test]
    fn bc1_roundtrip_quality() {
        let img = test_image(1);
        let mut opaque = img.clone();
        for p in opaque.data.chunks_mut(4) {
            p[3] = 255;
        }
        let enc = encode_image(&opaque, BcFormat::Bc1, Method::Cluster);
        assert_eq!(enc.len(), 64 * 8);
        let dec = decode_image(&enc, 32, 32, BcFormat::Bc1).unwrap();
        assert!(quality(&opaque, &dec).unwrap().psnr_rgb > 30.0);
    }

    #[test]
    fn bc3_alpha_and_dds() {
        let img = test_image(2);
        let enc = encode_image(&img, BcFormat::Bc3, Method::Range);
        let dds = write_dds(32, 32, BcFormat::Bc3, &enc);
        let (w, h, f, data) = read_dds(&dds).unwrap();
        assert_eq!((w, h, f), (32, 32, BcFormat::Bc3));
        let dec = decode_image(data, w, h, f).unwrap();
        let q = quality(&img, &dec).unwrap();
        assert!(q.psnr_alpha > 40.0, "alpha psnr {}", q.psnr_alpha);
    }

    #[test]
    fn bc1_transparency() {
        let mut px = [[200u8, 10, 10, 255]; 16];
        px[5][3] = 0;
        let mut out = [0u8; 8];
        encode_bc1_block(&px, Method::Cluster, &mut out);
        let mut dec = [[0u8; 4]; 16];
        decode_color_block(&out, true, &mut dec);
        assert_eq!(dec[5][3], 0);
        assert_eq!(dec[0][3], 255);
        assert!((dec[0][0] as i32 - 200).abs() < 8);
    }
}
