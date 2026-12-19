//! Deterministically generate the binary fixtures (original pixel art and
//! data files) used by the tests, README examples and smoke script.

use clap::Parser;
use gdt_retro::common::{finish, save_png, write_bytes, Img, Rgba, Rng};
use gdt_retro::tiles::{run, Encoding, Options};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Generate the retro fixtures (original tile art, sub-palette art, sprite sheet, bitmap font, data blobs) deterministically",
    long_about = "Writes <out>/png/*.png and <out>/data/*.bin. Running it twice with the same seed gives identical bytes.\n\n\
Exit codes: 0 ok, 2 usage/IO error."
)]
struct Cli {
    /// Output directory (normally fixtures/).
    out: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

const NIGHT: Rgba = [18, 14, 36, 255];
const STONE: Rgba = [60, 79, 124, 255];
const GOLD: Rgba = [232, 200, 106, 255];
const BONE: Rgba = [244, 240, 224, 255];

/// "Lantern Hill": a 160x96 night scene in exactly four colours, built from
/// tiles that repeat and mirror (stars, bricks, slopes) so dedup matters.
fn level(seed: u64) -> Img {
    let mut img = Img::new(160, 96, NIGHT);
    let mut rng = Rng::new(seed);
    // Stars: a small cross in one of two mirrored positions per sky tile.
    for ty in 0..6 {
        for tx in 0..20 {
            if rng.below(4) == 0 {
                let (x0, y0) = (tx * 8, ty * 8);
                let (sx, sy) = if rng.below(2) == 0 { (2, 3) } else { (5, 3) };
                img.set(x0 + sx, y0 + sy, BONE);
                if rng.below(2) == 0 {
                    img.set(x0 + sx, y0 + sy - 1, STONE);
                    img.set(x0 + sx, y0 + sy + 1, STONE);
                }
            }
        }
    }
    // Moon: 16x16 disc with craters at tile (16,1).
    for y in 0..16 {
        for x in 0..16 {
            let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
            if dx * dx + dy * dy <= 56.0 {
                let crater = ((x as i32 - 5).pow(2) + (y as i32 - 6).pow(2) <= 3)
                    || ((x as i32 - 10).pow(2) + (y as i32 - 10).pow(2) <= 2);
                img.set(128 + x, 8 + y, if crater { STONE } else { BONE });
            }
        }
    }
    // Hill: a symmetric mound of slopes (left slope tiles mirror right ones).
    let ground_top = 72;
    for x in 0..160usize {
        let d = (x as i32 - 64).abs();
        let top = (ground_top as i32 - (24 - d / 2).max(0)).max(48) as usize;
        for y in top..ground_top {
            img.set(x, y, STONE);
        }
        if top < ground_top {
            img.set(x, top, GOLD); // grassy rim lit by lanterns
        }
    }
    // Brick ground: 8x8 bricks with a chipped corner; odd rows mirrored.
    for ty in 9..12 {
        for tx in 0..20 {
            let (x0, y0) = (tx * 8, ty * 8);
            let mirror = ty % 2 == 1;
            for y in 0..8 {
                for x in 0..8 {
                    let lx = if mirror { 7 - x } else { x };
                    let mortar = y == 7 || lx == 7 || (y == 3 && lx < 4) || (lx == 3 && y < 3);
                    let chip = lx == 0 && y == 0;
                    img.set(x0 + x, y0 + y, if mortar || chip { NIGHT } else { STONE });
                }
            }
        }
    }
    // Lanterns on posts at three places.
    for &px in &[24usize, 64, 128] {
        for y in 52..72 {
            img.set(px, y, BONE);
        }
        img.fill_rect(px - 2, 46, 5, 6, GOLD);
        img.fill_rect(px - 1, 47, 3, 4, BONE);
        img.set(px, 45, STONE);
    }
    img
}

const BACK: Rgba = [8, 8, 16, 255];
const GROUPS: [[Rgba; 3]; 4] = [
    [
        [40, 60, 140, 255],
        [90, 130, 220, 255],
        [230, 230, 255, 255],
    ], // sky
    [
        [70, 70, 80, 255],
        [130, 130, 140, 255],
        [200, 200, 210, 255],
    ], // stone
    [[30, 110, 40, 255], [90, 180, 60, 255], [120, 80, 40, 255]], // grass
    [[150, 30, 20, 255], [240, 110, 30, 255], [255, 220, 90, 255]], // lava
];

/// 128x64 art where every tile draws from one 3-colour group plus backdrop.
fn palette_art(bad: bool) -> Img {
    let mut img = Img::new(128, 64, BACK);
    for ty in 0..8 {
        for tx in 0..16 {
            let g = &GROUPS[ty / 2];
            let variant = (tx * 3 + ty) % 4;
            for y in 0..8 {
                for x in 0..8 {
                    let c = match variant {
                        0 => Some(g[(x + y) % 3]),
                        1 => (y > 2).then_some(g[if x % 2 == 0 { 0 } else { 1 }]),
                        2 => ((x as i32 - 4).abs() + (y as i32 - 4).abs() < 4).then_some(g[2]),
                        _ => (y % 4 == 0).then_some(g[1]),
                    };
                    if let Some(c) = c {
                        img.set(tx * 8 + x, ty * 8 + y, c);
                    }
                }
            }
        }
    }
    if bad {
        // A tile mixing grass and lava, and a tile mixing sky and stone.
        for (tx, ty, a, b) in [(3usize, 3usize, 2usize, 3usize), (10, 5, 0, 1)] {
            for y in 0..8 {
                for x in 0..8 {
                    let g = if x < 4 { a } else { b };
                    img.set(tx * 8 + x, ty * 8 + y, GROUPS[g][(y / 3).min(2)]);
                }
            }
        }
    }
    img
}

const INK: Rgba = [20, 16, 32, 255];
const CLOAK: Rgba = [180, 60, 70, 255];
const SKIN: Rgba = [240, 200, 160, 255];
const LAMP: Rgba = [250, 220, 90, 255];
const WISP: Rgba = [140, 220, 255, 255];
const SHELL: Rgba = [70, 150, 90, 255];

/// 64x24 sheet with four 16x24 frames: keeper walk A/B, wisp, beetle.
fn sprite_sheet() -> Img {
    let mut img = Img::new(64, 24, [0, 0, 0, 0]);
    for f in 0..2 {
        let x0 = f * 16;
        // hood + face
        img.fill_rect(x0 + 5, 2, 6, 6, INK);
        img.fill_rect(x0 + 6, 3, 4, 4, CLOAK);
        img.fill_rect(x0 + 7, 5, 3, 2, SKIN);
        // cloak body
        img.fill_rect(x0 + 4, 8, 8, 10, INK);
        img.fill_rect(x0 + 5, 9, 6, 8, CLOAK);
        // lantern arm (sticks out to the right on the walk frames)
        img.fill_rect(x0 + 12, 11 + f, 2, 1, SKIN);
        img.fill_rect(x0 + 13, 12 + f, 2, 3, LAMP);
        // legs alternate
        let (l, r) = if f == 0 { (5, 9) } else { (6, 8) };
        img.fill_rect(x0 + l, 18, 2, 5, INK);
        img.fill_rect(x0 + r, 18, 2, 5, INK);
    }
    // wisp: 8x8 glowing ball off-grid at (37,6)
    for y in 0..8 {
        for x in 0..8 {
            let (dx, dy) = (x as f32 - 3.5, y as f32 - 3.5);
            let d = dx * dx + dy * dy;
            if d < 16.0 {
                img.set(
                    37 + x,
                    6 + y,
                    if d < 5.0 { [255, 255, 255, 255] } else { WISP },
                );
            }
        }
    }
    // beetle: 12x7 at the bottom of frame 3
    img.fill_rect(50, 17, 12, 6, INK);
    img.fill_rect(51, 18, 10, 4, SHELL);
    img.fill_rect(55, 18, 1, 4, INK);
    img.fill_rect(50, 23, 2, 1, INK);
    img.fill_rect(59, 23, 2, 1, INK);
    img
}

/// Original 4-ish pixel wide glyphs ('#' = ink), 7 rows each.
const GLYPHS: &[(char, &str)] = &[
    ('!', "#,#,#,#,#,.,#"),
    ('\'', "#,#,.,.,.,.,."),
    (',', "..,..,..,..,..,.#,#."),
    ('-', "...,...,...,###,...,...,..."),
    ('.', ".,.,.,.,.,.,#"),
    ('0', ".##.,#..#,#.##,####,##.#,#..#,.##."),
    ('1', ".#.,##.,.#.,.#.,.#.,.#.,###"),
    ('2', ".##.,#..#,...#,..#.,.#..,#...,####"),
    ('3', "###.,...#,...#,.##.,...#,...#,###."),
    ('4', "#..#,#..#,#..#,####,...#,...#,...#"),
    ('5', "####,#...,###.,...#,...#,#..#,.##."),
    ('6', ".##.,#...,#...,###.,#..#,#..#,.##."),
    ('7', "####,...#,..#.,.#..,.#..,.#..,.#.."),
    ('8', ".##.,#..#,#..#,.##.,#..#,#..#,.##."),
    ('9', ".##.,#..#,#..#,.###,...#,...#,.##."),
    (':', ".,#,.,.,.,#,."),
    ('?', ".##.,#..#,...#,..#.,.#..,....,.#.."),
    ('A', ".##.,#..#,#..#,####,#..#,#..#,#..#"),
    ('B', "###.,#..#,#..#,###.,#..#,#..#,###."),
    ('C', ".###,#...,#...,#...,#...,#...,.###"),
    ('D', "###.,#..#,#..#,#..#,#..#,#..#,###."),
    ('E', "####,#...,#...,###.,#...,#...,####"),
    ('F', "####,#...,#...,###.,#...,#...,#..."),
    ('G', ".###,#...,#...,#.##,#..#,#..#,.###"),
    ('H', "#..#,#..#,#..#,####,#..#,#..#,#..#"),
    ('I', "###,.#.,.#.,.#.,.#.,.#.,###"),
    ('J', "..##,...#,...#,...#,...#,#..#,.##."),
    ('K', "#..#,#.#.,##..,#...,##..,#.#.,#..#"),
    ('L', "#...,#...,#...,#...,#...,#...,####"),
    ('M', "#...#,##.##,#.#.#,#.#.#,#...#,#...#,#...#"),
    ('N', "#..#,##.#,##.#,#.##,#.##,#..#,#..#"),
    ('O', ".##.,#..#,#..#,#..#,#..#,#..#,.##."),
    ('P', "###.,#..#,#..#,###.,#...,#...,#..."),
    ('Q', ".##.,#..#,#..#,#..#,#.#.,#..#,.#.#"),
    ('R', "###.,#..#,#..#,###.,#.#.,#..#,#..#"),
    ('S', ".###,#...,#...,.##.,...#,...#,###."),
    ('T', "#####,..#..,..#..,..#..,..#..,..#..,..#.."),
    ('U', "#..#,#..#,#..#,#..#,#..#,#..#,.##."),
    ('V', "#...#,#...#,#...#,#...#,.#.#.,.#.#.,..#.."),
    ('W', "#...#,#...#,#...#,#.#.#,#.#.#,##.##,#...#"),
    ('X', "#..#,#..#,.##.,.##.,.##.,#..#,#..#"),
    ('Y', "#...#,#...#,.#.#.,..#..,..#..,..#..,..#.."),
    ('Z', "####,...#,..#.,.##.,.#..,#...,####"),
];

/// 128x32 grid of 8x8 cells for codes 32..=95 on an opaque background.
fn font_sheet() -> Img {
    let mut img = Img::new(128, 32, [16, 16, 32, 255]);
    for (ch, rows) in GLYPHS {
        let i = *ch as usize - 32;
        let (cx, cy) = ((i % 16) * 8, (i / 16) * 8);
        for (y, row) in rows.split(',').enumerate() {
            for (x, b) in row.chars().enumerate() {
                if b == '#' {
                    img.set(cx + 1 + x, cy + y, [250, 246, 230, 255]);
                }
            }
        }
    }
    img
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let png = cli.out.join("png");
    let data = cli.out.join("data");
    let lvl = level(cli.seed);
    save_png(&png.join("level.png"), &lvl)?;
    save_png(&png.join("palette_ok.png"), &palette_art(false))?;
    save_png(&png.join("palette_bad.png"), &palette_art(true))?;
    save_png(&png.join("sprite_sheet.png"), &sprite_sheet())?;
    save_png(&png.join("font.png"), &font_sheet())?;
    // Level tile map as raw bytes: a realistic compression input.
    let opt = Options {
        tile_h: 8,
        bpp: 2,
        allow_flips: true,
        encoding: Encoding::PlanarRows,
    };
    let (_, _, tileset, map) = run(&lvl, &opt, None)?;
    let mut level_bin = map;
    level_bin.extend(tileset);
    // Repeat with small variations, like several screens of one area.
    let base = level_bin.clone();
    for k in 1..4u8 {
        level_bin.extend(
            base.iter()
                .map(|b| if *b == 0x10 { b.wrapping_add(k) } else { *b }),
        );
    }
    write(&data.join("level.bin"), &level_bin)?;
    let mut rng = Rng::new(cli.seed.wrapping_add(99));
    let noise: Vec<u8> = (0..2048).map(|_| rng.next_u64() as u8).collect();
    write(&data.join("noise.bin"), &noise)?;
    println!("fixtures written to {}", cli.out.display());
    Ok(true)
}

fn write(p: &Path, d: &[u8]) -> anyhow::Result<()> {
    Ok(write_bytes(p, d)?)
}
