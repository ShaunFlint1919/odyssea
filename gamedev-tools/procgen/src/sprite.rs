//! Mirrored-mask pixel-art sprite generator (creatures, ships, random blobs)
//! with outlines, two-tone palettes and directional shading.

use crate::rng::Rng;
use crate::{Error, Result};

/// Template cell kinds (left half of a sprite; mirrored horizontally).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    Empty,
    /// Always outline/solid dark.
    Solid,
    /// Body or empty at random.
    BodyOrEmpty,
    /// Body or outline at random (rendered in the accent colour when body).
    BodyOrSolid,
    /// Always body.
    Body,
}

/// A half-mask template.
#[derive(Debug, Clone)]
pub struct Template {
    pub half_w: usize,
    pub h: usize,
    pub cells: Vec<Cell>,
}

impl Template {
    /// Parse rows of `.` empty, `#` solid, `?` body/empty, `*` body/solid, `o` body.
    pub fn parse(text: &str) -> Result<Self> {
        let rows: Vec<&str> = text
            .lines()
            .map(|l| l.trim_end())
            .filter(|l| !l.is_empty() && !l.starts_with(';'))
            .collect();
        if rows.is_empty() {
            return Err(Error::Parse("empty sprite template".into()));
        }
        let half_w = rows[0].chars().count();
        let mut cells = Vec::with_capacity(half_w * rows.len());
        for (y, r) in rows.iter().enumerate() {
            if r.chars().count() != half_w {
                return Err(Error::Parse(format!(
                    "template row {y} has a different width"
                )));
            }
            for ch in r.chars() {
                cells.push(match ch {
                    '.' => Cell::Empty,
                    '#' => Cell::Solid,
                    '?' => Cell::BodyOrEmpty,
                    '*' => Cell::BodyOrSolid,
                    'o' => Cell::Body,
                    c => return Err(Error::Parse(format!("bad template char {c:?}"))),
                });
            }
        }
        Ok(Template {
            half_w,
            h: rows.len(),
            cells,
        })
    }

    /// Built-in templates: `creature`, `ship`, `robot`.
    pub fn builtin(name: &str) -> Result<Self> {
        let t = match name {
            "creature" => "......\n...?**\n..??*o\n.???*o\n.??**o\n..??*o\n.???oo\n????*o\n.?.??*\n?..?..",
            "ship" => "......\n....??\n....?#\n...??#\n...??#\n..???#\n.???**\n.???**\n.???**\n.????#\n...???\n......",
            "robot" => "......\n..????\n..?*oo\n..?*oo\n..????\n....?o\n.??*oo\n?.?*oo\n?.?*oo\n..??.o\n..??..\n.???..",
            other => return Err(Error::Invalid(format!("unknown template '{other}' (creature|ship|robot|random)"))),
        };
        Template::parse(t)
    }

    /// A random template: body probability falls off away from the centre line.
    pub fn random(half_w: usize, h: usize, rng: &mut Rng) -> Self {
        let mut cells = Vec::with_capacity(half_w * h);
        for y in 0..h {
            for x in 0..half_w {
                let cx = (x + 1) as f64 / half_w as f64; // 1 at centre line
                let cy = 1.0 - ((y as f64 + 0.5) / h as f64 - 0.5).abs() * 2.0;
                let p = cx * 0.7 + cy * 0.3;
                let r = rng.f64();
                cells.push(if x == 0 || y == 0 || y + 1 == h {
                    Cell::Empty
                } else if r < p * 0.25 {
                    Cell::Body
                } else if r < p * 0.75 {
                    Cell::BodyOrEmpty
                } else if r < p * 0.9 {
                    Cell::BodyOrSolid
                } else {
                    Cell::Empty
                });
            }
        }
        Template { half_w, h, cells }
    }
}

/// Generator parameters.
#[derive(Debug, Clone)]
pub struct SpriteOptions {
    /// Probability a random body cell is filled.
    pub fill: f64,
    /// Minimum fraction of the sprite that must be body.
    pub min_fill: f64,
    /// Require a single 4-connected shape.
    pub connected: bool,
    pub attempts: usize,
    /// Optional fixed palette (RGB); otherwise derived from the seed.
    pub palette: Vec<[u8; 3]>,
    pub shading: f64,
}

/// A rendered sprite (RGBA, including a 1px outline margin).
#[derive(Debug, Clone)]
pub struct Sprite {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
    pub fill_ratio: f64,
    pub attempts: usize,
    pub mask_hash: u64,
}

const E: u8 = 0;
const BODY: u8 = 1;
const ACCENT: u8 = 2;
const LINE: u8 = 3;

/// HSV (all 0..1) to RGB bytes.
pub fn hsv(h: f64, s: f64, v: f64) -> [u8; 3] {
    let h6 = (h.rem_euclid(1.0)) * 6.0;
    let i = h6.floor() as i32;
    let f = h6 - i as f64;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

/// Build the mirrored mask into `m` (size (2*half_w+2) x (h+2)). Returns body count.
fn build_mask(t: &Template, opts: &SpriteOptions, rng: &mut Rng, m: &mut [u8]) -> usize {
    let w = t.half_w * 2 + 2;
    m.fill(E);
    let mut body = 0;
    for y in 0..t.h {
        for x in 0..t.half_w {
            let v = match t.cells[y * t.half_w + x] {
                Cell::Empty => E,
                Cell::Solid => LINE,
                Cell::Body => BODY,
                Cell::BodyOrEmpty => {
                    if rng.chance(opts.fill) {
                        BODY
                    } else {
                        E
                    }
                }
                Cell::BodyOrSolid => {
                    if rng.chance(opts.fill) {
                        ACCENT
                    } else {
                        LINE
                    }
                }
            };
            if v == BODY || v == ACCENT {
                body += 2;
            }
            m[(y + 1) * w + 1 + x] = v;
            m[(y + 1) * w + w - 2 - x] = v;
        }
    }
    // outline: empty cells touching body
    for y in 0..t.h + 2 {
        for x in 0..w {
            if m[y * w + x] != E {
                continue;
            }
            let touches = [(0i32, -1i32), (0, 1), (-1, 0), (1, 0)]
                .iter()
                .any(|&(dx, dy)| {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    nx >= 0
                        && ny >= 0
                        && (nx as usize) < w
                        && (ny as usize) < t.h + 2
                        && matches!(m[ny as usize * w + nx as usize], BODY | ACCENT)
                });
            if touches {
                m[y * w + x] = LINE + 1; // temporary marker so it does not cascade
            }
        }
    }
    for c in m.iter_mut() {
        if *c == LINE + 1 {
            *c = LINE;
        }
    }
    body
}

/// Number of 4-connected non-empty components.
fn components(m: &[u8], w: usize, h: usize, stack: &mut Vec<usize>, seen: &mut Vec<bool>) -> usize {
    seen.clear();
    seen.resize(m.len(), false);
    let mut n = 0;
    for start in 0..m.len() {
        if m[start] == E || seen[start] {
            continue;
        }
        n += 1;
        stack.clear();
        stack.push(start);
        seen[start] = true;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            let mut visit = |j: usize| {
                if m[j] != E && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
    }
    n
}

/// Generate one sprite. Fails with `Error::Constraint` when no attempt satisfies the options.
pub fn generate(t: &Template, opts: &SpriteOptions, rng: &mut Rng) -> Result<Sprite> {
    let w = t.half_w * 2 + 2;
    let h = t.h + 2;
    let mut m = vec![E; w * h];
    let mut stack = Vec::with_capacity(w * h);
    let mut seen = Vec::with_capacity(w * h);
    let interior = (t.half_w * 2 * t.h).max(1) as f64;
    for attempt in 1..=opts.attempts.max(1) {
        let body = build_mask(t, opts, rng, &mut m);
        let fill = body as f64 / interior;
        if fill < opts.min_fill {
            continue;
        }
        if opts.connected && components(&m, w, h, &mut stack, &mut seen) != 1 {
            continue;
        }
        // palette
        let (c1, c2) = if opts.palette.len() >= 2 {
            let i = rng.index(opts.palette.len());
            let j = (i + 1 + rng.index(opts.palette.len() - 1)) % opts.palette.len();
            (opts.palette[i], opts.palette[j])
        } else {
            let hue = rng.f64();
            (
                hsv(hue, rng.range_f64(0.45, 0.8), 0.85),
                hsv(hue + rng.range_f64(0.25, 0.6), 0.7, 0.95),
            )
        };
        let mut rgba = vec![0u8; w * h * 4];
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for y in 0..h {
            for x in 0..w {
                let v = m[y * w + x];
                hash = (hash ^ v as u64).wrapping_mul(0x0100_0000_01b3);
                let px = &mut rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
                if v == E {
                    continue;
                }
                let rgb = if v == LINE {
                    [24, 20, 28]
                } else {
                    let base = if v == ACCENT { c2 } else { c1 };
                    // light from the top-left: highlight cells with an outline above,
                    // darken towards the bottom and cells with an outline below.
                    let mut k = 1.0 - opts.shading * (y as f64 / h as f64);
                    if y > 0 && m[(y - 1) * w + x] == LINE {
                        k += opts.shading * 0.5;
                    }
                    if y + 1 < h && m[(y + 1) * w + x] == LINE {
                        k -= opts.shading * 0.4;
                    }
                    [0, 1, 2].map(|c| (base[c] as f64 * k).clamp(0.0, 255.0) as u8)
                };
                px.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        return Ok(Sprite {
            w,
            h,
            rgba,
            fill_ratio: fill,
            attempts: attempt,
            mask_hash: hash,
        });
    }
    Err(Error::Constraint(format!(
        "no sprite met min_fill={} connected={} in {} attempts",
        opts.min_fill, opts.connected, opts.attempts
    )))
}

/// Blit sprites into a sheet image (RGBA) with integer scaling and padding.
pub fn sheet(sprites: &[Sprite], cols: usize, scale: usize, pad: usize) -> (usize, usize, Vec<u8>) {
    let cols = cols.max(1);
    let rows = sprites.len().div_ceil(cols);
    let sw = sprites.iter().map(|s| s.w).max().unwrap_or(1) * scale + pad;
    let sh = sprites.iter().map(|s| s.h).max().unwrap_or(1) * scale + pad;
    let (w, h) = (cols * sw + pad, rows * sh + pad);
    let mut img = vec![0u8; w * h * 4];
    for (i, s) in sprites.iter().enumerate() {
        let (ox, oy) = (pad + (i % cols) * sw, pad + (i / cols) * sh);
        for y in 0..s.h * scale {
            for x in 0..s.w * scale {
                let src = ((y / scale) * s.w + x / scale) * 4;
                let dst = ((oy + y) * w + ox + x) * 4;
                img[dst..dst + 4].copy_from_slice(&s.rgba[src..src + 4]);
            }
        }
    }
    (w, h, img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> SpriteOptions {
        SpriteOptions {
            fill: 0.6,
            min_fill: 0.2,
            connected: true,
            attempts: 200,
            palette: vec![],
            shading: 0.3,
        }
    }

    #[test]
    fn sprites_are_symmetric_and_deterministic() {
        let t = Template::builtin("ship").unwrap();
        let a = generate(&t, &opts(), &mut Rng::new(5)).unwrap();
        let b = generate(&t, &opts(), &mut Rng::new(5)).unwrap();
        assert_eq!(a.rgba, b.rgba);
        for y in 0..a.h {
            for x in 0..a.w {
                let l = (y * a.w + x) * 4;
                let r = (y * a.w + (a.w - 1 - x)) * 4;
                assert_eq!(a.rgba[l..l + 4], a.rgba[r..r + 4]);
            }
        }
        assert!(a.fill_ratio >= 0.2);
    }

    #[test]
    fn impossible_constraints_fail() {
        let t = Template::parse("..\n..").unwrap();
        let mut o = opts();
        o.attempts = 5;
        assert!(matches!(
            generate(&t, &o, &mut Rng::new(1)),
            Err(Error::Constraint(_))
        ));
        assert!(Template::parse("ab\n").is_err());
        let (w, h, img) = sheet(
            &[generate(
                &Template::builtin("creature").unwrap(),
                &opts(),
                &mut Rng::new(2),
            )
            .unwrap()],
            1,
            2,
            1,
        );
        assert_eq!(img.len(), w * h * 4);
    }
}
