//! Deterministically (re)generates the binary / mesh fixtures used by the
//! smoke test. Text fixtures (shaders, JSON, TOML, .cube) are hand-written.

use clap::Parser;
use gdt_graphics::common::{finish, save_png, write_obj, write_text, Corner, ImageF, Mesh, Rng};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Generate deterministic PNG / OBJ fixtures for the gdt-graphics smoke tests"
)]
struct Cli {
    /// Output directory (png/, sprites/, obj/ are created inside).
    #[arg(default_value = "fixtures")]
    out: PathBuf,
    #[arg(long, default_value_t = 1234)]
    seed: u64,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn disk(img: &mut ImageF, cx: f32, cy: f32, r: f32, c: [f32; 4]) {
    for y in 0..img.height {
        for x in 0..img.width {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            if dx * dx + dy * dy < r * r {
                img.set(x, y, c);
            }
        }
    }
}

const PALETTE: [[f32; 3]; 4] = [
    [0.059, 0.220, 0.059],
    [0.188, 0.384, 0.188],
    [0.545, 0.675, 0.059],
    [0.608, 0.737, 0.059],
];

fn run(cli: Cli) -> anyhow::Result<bool> {
    let mut rng = Rng::new(cli.seed);
    let png = |name: &str, img: &ImageF| save_png(&cli.out.join("png").join(name), img);

    // Heightmap: sum of Gaussian bumps (tileable by wrapping distances).
    let mut h = ImageF::new(64, 64);
    let bumps: Vec<(f32, f32, f32, f32)> = (0..12)
        .map(|_| {
            (
                rng.next_f32() * 64.0,
                rng.next_f32() * 64.0,
                3.0 + rng.next_f32() * 8.0,
                0.3 + rng.next_f32() * 0.7,
            )
        })
        .collect();
    for y in 0..64 {
        for x in 0..64 {
            let mut v = 0.0;
            for &(bx, by, r, a) in &bumps {
                let dx = (x as f32 - bx).abs().min(64.0 - (x as f32 - bx).abs());
                let dy = (y as f32 - by).abs().min(64.0 - (y as f32 - by).abs());
                v += a * (-(dx * dx + dy * dy) / (2.0 * r * r)).exp();
            }
            let v = (v * 0.6).min(1.0);
            h.set(x, y, [v, v, v, 1.0]);
        }
    }
    png("heightmap.png", &h)?;

    // Colour gradient with noise, for palette / LUT / mips.
    let mut g = ImageF::new(64, 64);
    for y in 0..64 {
        for x in 0..64 {
            let n = rng.next_f32() * 0.05;
            g.set(
                x,
                y,
                [
                    x as f32 / 63.0,
                    y as f32 / 63.0,
                    1.0 - x as f32 / 63.0 * 0.5 + n - 0.5 * n,
                    1.0,
                ],
            );
        }
    }
    png("gradient.png", &g)?;
    let mut npot = ImageF::new(60, 40);
    for (i, p) in npot.px.iter_mut().enumerate() {
        *p = [(i % 60) as f32 / 59.0, 0.5, (i / 60) as f32 / 39.0, 1.0];
    }
    png("npot.png", &npot)?;

    // Alpha-tested foliage.
    let mut fol = ImageF::new(64, 64);
    for _ in 0..40 {
        let (x, y) = (rng.next_f32() * 64.0, rng.next_f32() * 64.0);
        disk(
            &mut fol,
            x,
            y,
            1.5 + rng.next_f32() * 3.0,
            [0.2, 0.6, 0.1, 1.0],
        );
    }
    png("foliage.png", &fol)?;

    // Glyphs: a ring with margin, and one touching the border.
    let mut glyph = ImageF::new(64, 64);
    disk(&mut glyph, 32.0, 32.0, 20.0, [1.0; 4]);
    disk(&mut glyph, 32.0, 32.0, 11.0, [0.0; 4]);
    png("glyph.png", &glyph)?;
    let mut edge = ImageF::new(64, 64);
    disk(&mut edge, 32.0, 32.0, 31.0, [1.0; 4]);
    png("glyph_edge.png", &edge)?;

    // Broken normal map: random non-normalised vectors.
    let mut bad = ImageF::new(16, 16);
    for p in &mut bad.px {
        *p = [rng.next_f32(), rng.next_f32(), rng.next_f32() * 0.5, 1.0];
    }
    png("bad_normal.png", &bad)?;

    // Grid sheet: 4x2 cells of 16x16, 6 filled.
    let mut sheet = ImageF::new(64, 32);
    for cell in 0..6u32 {
        let (cx, cy) = ((cell % 4) * 16, (cell / 4) * 16);
        let r = 3.0 + cell as f32;
        disk(
            &mut sheet,
            cx as f32 + 8.0,
            cy as f32 + 8.0,
            r.min(7.5),
            [cell as f32 / 6.0, 0.4, 0.8, 1.0],
        );
    }
    png("sheet.png", &sheet)?;

    // Pixel art on a 4-colour palette, and a variant with stray colours.
    let mut pix = ImageF::new(16, 16);
    for (i, p) in pix.px.iter_mut().enumerate() {
        let c = PALETTE[((i % 16) / 4 + (i / 16) / 4) % 4];
        *p = [c[0], c[1], c[2], 1.0];
    }
    png("pixel_ok.png", &pix)?;
    pix.set(5, 5, [1.0, 0.0, 1.0, 1.0]);
    pix.set(9, 2, [0.5, 0.5, 0.5, 1.0]);
    png("pixel_bad.png", &pix)?;
    let hex: Vec<String> = PALETTE
        .iter()
        .map(|c| gdt_graphics::palette::to_hex(*c))
        .collect();
    write_text(&cli.out.join("palette.hex"), &(hex.join("\n") + "\n"))?;

    // Sprites with transparent borders, including one duplicate.
    let sprites = cli.out.join("sprites");
    for (i, (w, hh, r)) in [
        (24u32, 24u32, 9.0f32),
        (32, 16, 6.0),
        (16, 40, 7.0),
        (20, 20, 8.0),
        (48, 48, 20.0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = ImageF::new(w, hh);
        let col = [rng.next_f32(), rng.next_f32(), rng.next_f32(), 1.0];
        disk(&mut s, w as f32 / 2.0, hh as f32 / 2.0, r, col);
        save_png(&sprites.join(format!("sprite_{i}.png")), &s)?;
        if i == 0 {
            save_png(&sprites.join("sprite_0_copy.png"), &s)?;
        }
    }

    write_meshes(&cli.out.join("obj"))?;
    println!("fixtures written to {}", cli.out.display());
    Ok(true)
}

fn c(v: usize, vt: usize) -> Corner {
    Corner {
        v: v as u32,
        vt: Some(vt as u32),
    }
}

fn write_meshes(dir: &Path) -> anyhow::Result<()> {
    // UV sphere with shared seam / pole positions and separate texcoords.
    let (seg, rings) = (24usize, 12usize);
    let mut m = Mesh::default();
    m.positions.push([0.0, 1.0, 0.0]);
    for j in 1..rings {
        let th = PI * j as f64 / rings as f64;
        for i in 0..seg {
            let ph = 2.0 * PI * i as f64 / seg as f64;
            m.positions
                .push([th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin()]);
        }
    }
    m.positions.push([0.0, -1.0, 0.0]);
    for j in 0..=rings {
        for i in 0..=seg {
            m.uvs
                .push([i as f64 / seg as f64, 1.0 - j as f64 / rings as f64]);
        }
    }
    let pv = |j: usize, i: usize| -> usize {
        if j == 0 {
            0
        } else if j == rings {
            1 + (rings - 1) * seg
        } else {
            1 + (j - 1) * seg + i % seg
        }
    };
    let tv = |j: usize, i: usize| j * (seg + 1) + i;
    for j in 0..rings {
        for i in 0..seg {
            let (a, b, cc, d) = ((j, i), (j, i + 1), (j + 1, i + 1), (j + 1, i));
            if j != 0 {
                m.tris.push([
                    c(pv(a.0, a.1), tv(a.0, a.1)),
                    c(pv(b.0, b.1), tv(b.0, b.1)),
                    c(pv(cc.0, cc.1), tv(cc.0, cc.1)),
                ]);
            }
            if j != rings - 1 {
                m.tris.push([
                    c(pv(a.0, a.1), tv(a.0, a.1)),
                    c(pv(cc.0, cc.1), tv(cc.0, cc.1)),
                    c(pv(d.0, d.1), tv(d.0, d.1)),
                ]);
            }
        }
    }
    write_text(&dir.join("sphere.obj"), &write_obj(&m))?;

    // Lightmapped 4x4 plane: each quad gets its own chart with a gutter.
    let lightmap = |bad: bool| -> Mesh {
        let mut m = Mesh::default();
        for q in 0..16usize {
            let (qx, qy) = ((q % 4) as f64, (q / 4) as f64);
            let base = m.positions.len();
            for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                m.positions.push([qx + dx, 0.0, qy + dy]);
            }
            // Bad variant: quad 5 reuses quad 0's chart, quad 15's chart is 2x too big (and leaves [0,1]).
            let chart = if bad && q == 5 { 0 } else { q };
            let (cx, cy) = ((chart % 4) as f64 * 0.25, (chart / 4) as f64 * 0.25);
            let s = if bad && q == 15 { 0.42 } else { 0.21 };
            let tb = m.uvs.len();
            for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                m.uvs.push([cx + 0.02 + dx * s, cy + 0.02 + dy * s]);
            }
            m.tris
                .push([c(base, tb), c(base + 1, tb + 1), c(base + 2, tb + 2)]);
            m.tris
                .push([c(base, tb), c(base + 2, tb + 2), c(base + 3, tb + 3)]);
        }
        m
    };
    write_text(&dir.join("lightmap_ok.obj"), &write_obj(&lightmap(false)))?;
    write_text(&dir.join("lightmap_bad.obj"), &write_obj(&lightmap(true)))?;
    Ok(())
}
