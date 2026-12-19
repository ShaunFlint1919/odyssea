//! `cargo xtask <cmd>` — developer automation.
//!
//! * `fixtures` — deterministically (re)generates `fixtures/generated/`:
//!   compiled tracks, textures/decals/meshes, honest + tampered replays,
//!   a telemetry session, and a fake web build for budget checks.
//! * `clean` — removes generated fixtures and demo output.

use anyhow::{Context, Result};
use image::{Rgba, RgbaImage};
use rc_core::rng::Rng;
use rc_core::{Track, TuningFile};
use rc_proto::replay::{record_bot_run, BotRunOptions};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
}

fn main() -> Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or_else(|| "help".into());
    match cmd.as_str() {
        "fixtures" => fixtures(),
        "clean" => {
            for d in ["fixtures/generated", "out"] {
                let p = root().join(d);
                if p.exists() {
                    std::fs::remove_dir_all(&p)?;
                    println!("removed {}", p.display());
                }
            }
            Ok(())
        }
        _ => {
            println!("usage: cargo xtask <fixtures|clean>");
            Ok(())
        }
    }
}

fn fixtures() -> Result<()> {
    let root = root();
    let gen = root.join("fixtures/generated");
    let mut rng = Rng::new(2026);

    // --- Tracks ------------------------------------------------------------------
    let mut tracks = Vec::new();
    for name in ["harbor_sprint", "dust_bowl", "garage_loop"] {
        let text = std::fs::read_to_string(root.join(format!("fixtures/tracks/{name}.json")))?;
        let src = track_compiler::parse_source(&text).map_err(|d| anyhow::anyhow!("{d}"))?;
        let out = track_compiler::compile(&src, &Default::default()).map_err(|d| {
            anyhow::anyhow!(
                "{name}: {}",
                d.iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })?;
        let bytes = out.track.to_bytes();
        write(&gen.join(format!("tracks/{name}.rctrk")), &bytes)?;
        tracks.push((name, Track::from_bytes(&bytes)?));
    }
    println!("tracks: {} compiled", tracks.len());

    // --- Textures / decals / meshes --------------------------------------------------
    let checker = RgbaImage::from_fn(1024, 1024, |x, y| {
        if ((x / 64) + (y / 64)) % 2 == 0 {
            Rgba([230, 230, 230, 255])
        } else {
            Rgba([40, 40, 48, 255])
        }
    });
    checker.save(path_mk(&gen.join("assets/textures/asphalt_checker.png"))?)?;
    let grad = RgbaImage::from_fn(1000, 600, |x, y| {
        Rgba([(x * 255 / 1000) as u8, (y * 255 / 600) as u8, 140, 255])
    });
    grad.save(path_mk(&gen.join("assets/textures/sky_gradient.png"))?)?;
    let mut noise = RgbaImage::new(512, 512);
    for p in noise.pixels_mut() {
        let v = 120 + (rng.next_u32() % 60) as u8;
        *p = Rgba([v, (v as u16 * 9 / 10) as u8, (v as u16 * 7 / 10) as u8, 255]);
    }
    noise.save(path_mk(&gen.join("assets/textures/dirt_noise.png"))?)?;
    let decal = RgbaImage::from_fn(300, 200, |x, y| {
        let dx = x as f32 - 150.0;
        let dy = y as f32 - 100.0;
        let a = (255.0 - (dx * dx + dy * dy).sqrt() * 2.0).clamp(0.0, 255.0) as u8;
        Rgba([250, 120, 20, a])
    });
    decal.save(path_mk(&gen.join("assets/decals/flame_burst.png"))?)?;
    write(
        &gen.join("assets/meshes/buggy_body.obj"),
        box_obj(1.8, 0.6, 3.2).as_bytes(),
    )?;
    write(
        &gen.join("assets/meshes/wheel.obj"),
        cylinder_obj(0.35, 0.25, 24).as_bytes(),
    )?;
    write(
        &gen.join("assets/props/traffic_cone.obj"),
        cylinder_obj(0.2, 0.7, 12).as_bytes(),
    )?;
    write(
        &gen.join("assets/data/harbor_sprint.json"),
        &std::fs::read(root.join("fixtures/tracks/harbor_sprint.json"))?,
    )?;

    // Livery atlas inputs: decals, badges, icons of varied sizes.
    let shapes = [
        ("flames", 256, 128),
        ("stripes_wide", 220, 48),
        ("number_07", 64, 64),
        ("number_42", 64, 64),
        ("sponsor_turbo", 180, 60),
        ("checker_band", 256, 32),
        ("lightning", 96, 160),
        ("star", 72, 72),
    ];
    for (i, (name, w, h)) in shapes.iter().enumerate() {
        let c = [
            (60 + i * 23) as u8,
            (200 - i * 17) as u8,
            (90 + i * 19) as u8,
        ];
        let img = RgbaImage::from_fn(*w, *h, |x, y| {
            let edge = x < 2 || y < 2 || x + 2 >= *w || y + 2 >= *h;
            if edge {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([c[0], c[1], c[2], if (x + y) % 7 == 0 { 160 } else { 255 }])
            }
        });
        img.save(path_mk(&gen.join(format!("livery/decals/{name}.png")))?)?;
    }
    for i in 0..6 {
        RgbaImage::from_pixel(
            32,
            32,
            Rgba([(i * 40) as u8, 180, 255 - (i * 30) as u8, 255]),
        )
        .save(path_mk(&gen.join(format!("livery/badges/tier_{i}.png")))?)?;
    }
    for name in ["garage", "shop", "trophy", "settings"] {
        RgbaImage::from_fn(48, 48, |x, y| {
            if (x as i32 - 24).abs() + (y as i32 - 24).abs() < 20 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        })
        .save(path_mk(&gen.join(format!("livery/icons/{name}.png")))?)?;
    }
    println!("assets: textures, decals, meshes, livery inputs");

    // --- Replays --------------------------------------------------------------------
    let tuning = TuningFile::load(&root.join("fixtures/tuning/vehicles.json"))?;
    let rp = gen.join("replays");
    let harbor = &tracks[0].1;
    let honest = record_bot_run(harbor, &tuning, "rc_buggy", &BotRunOptions::default())
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        honest.claims.finish_tick.is_some(),
        "autopilot failed to finish Harbor Sprint"
    );
    write(
        &rp.join("harbor_honest.json"),
        serde_json::to_string(&honest)?.as_bytes(),
    )?;
    let rival = record_bot_run(
        harbor,
        &tuning,
        "apex_proto",
        &BotRunOptions {
            noise_seed: 99,
            ..Default::default()
        },
    )
    .map_err(anyhow::Error::msg)?;
    write(
        &rp.join("harbor_rival_noisy.json"),
        serde_json::to_string(&rival)?.as_bytes(),
    )?;
    let dust = record_bot_run(
        &tracks[1].1,
        &tuning,
        "dune_hopper",
        &BotRunOptions::default(),
    )
    .map_err(anyhow::Error::msg)?;
    write(
        &gen.join("replays_dust/dust_honest.json"),
        serde_json::to_string(&dust)?.as_bytes(),
    )?;

    let mut t = honest.clone();
    t.claims.lap_ticks[1] -= 120; // claims a lap 2 s faster than driven
    write(
        &rp.join("harbor_tampered_laptime.json"),
        serde_json::to_string(&t)?.as_bytes(),
    )?;
    let mut t = honest.clone();
    for i in &mut t.inputs[900..1000] {
        i.buttons |= rc_core::ControlInput::NITRO; // inputs edited after the fact
    }
    write(
        &rp.join("harbor_edited_inputs.json"),
        serde_json::to_string(&t)?.as_bytes(),
    )?;
    let mut t = honest.clone();
    for s in t.claims.samples.iter_mut().skip(10).take(3) {
        s.speed = 55.0; // speed hack claims
    }
    write(
        &rp.join("harbor_speedhack.json"),
        serde_json::to_string(&t)?.as_bytes(),
    )?;
    let mut t = honest.clone();
    if let Some(s) = t.claims.samples.get_mut(20) {
        s.x += 400.0; // teleport outside the walls
    }
    write(
        &rp.join("harbor_teleport.json"),
        serde_json::to_string(&t)?.as_bytes(),
    )?;
    let mut t = honest.clone();
    t.track_hash = rc_core::hash::hex64(tracks[2].1.hash);
    write(
        &rp.join("harbor_wrong_track.json"),
        serde_json::to_string(&t)?.as_bytes(),
    )?;
    println!(
        "replays: honest ({} ticks, laps {:?}) + 5 tampered variants + rival + dust",
        honest.inputs.len(),
        honest.claims.lap_ticks
    );

    // --- Telemetry --------------------------------------------------------------------
    let mut jsonl = String::new();
    for s in perf_collector::synth("pixel-7a-midrange", 6000, 7) {
        jsonl.push_str(&serde_json::to_string(&s)?);
        jsonl.push('\n');
    }
    write(&gen.join("perf/session_midrange.jsonl"), jsonl.as_bytes())?;

    // --- Fake web build for bundle-budget ------------------------------------------
    let dist = gen.join("dist");
    let incompressible =
        |n: usize, rng: &mut Rng| (0..n).map(|_| rng.next_u32() as u8).collect::<Vec<u8>>();
    write(
        &dist.join("pkg/rc_game_bg.wasm"),
        &incompressible(5_400_000, &mut rng),
    )?;
    write(
        &dist.join("pkg/rc_game.js"),
        "export function tick(){return 1}\n"
            .repeat(9_000)
            .as_bytes(),
    )?;
    write(
        &dist.join("index.html"),
        b"<!doctype html><title>RC</title><script type=module src=pkg/rc_game.js></script>",
    )?;
    write(
        &dist.join("assets/textures/atlas_liveries.rctx"),
        &incompressible(2_100_000, &mut rng),
    )?;
    write(
        &dist.join("assets/textures/env_harbor.rctx"),
        &incompressible(3_900_000, &mut rng),
    )?;
    write(
        &dist.join("assets/shaders/car_paint.wgsl"),
        "fn main() {}\n".repeat(2_000).as_bytes(),
    )?;
    for (name, track) in &tracks {
        write(
            &dist.join(format!("assets/tracks/{name}.rctrk")),
            &track.to_bytes(),
        )?;
    }
    write(
        &dist.join("assets/audio/music_loop.ogg"),
        &incompressible(2_600_000, &mut rng),
    )?;
    write(
        &dist.join("pkg/rc_game_bg.wasm.map"),
        &incompressible(1000, &mut rng),
    )?;
    // Baseline from "main": smaller wasm & textures to show deltas.
    let baseline = serde_json::json!({
        "total": 13_169_400u64,
        "categories": { "wasm": 4_900_000u64, "js": 9_000u64, "textures": 5_600_000u64, "tracks": 60_000u64, "audio": 2_600_000u64, "shaders": 400u64 },
        "files": { "pkg/rc_game_bg.wasm": 4_900_000u64 }
    });
    write(
        &gen.join("dist_baseline.json"),
        serde_json::to_string_pretty(&baseline)?.as_bytes(),
    )?;
    println!("dist: fake web build + baseline");
    println!("fixtures written to {}", gen.display());
    Ok(())
}

fn path_mk(p: &Path) -> Result<&Path> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    Ok(p)
}

fn box_obj(w: f32, h: f32, l: f32) -> String {
    let (x, y, z) = (w / 2.0, h, l / 2.0);
    let mut s = String::from("# generated box\no body\n");
    for (px, py, pz) in [
        (-x, 0.0, -z),
        (x, 0.0, -z),
        (x, y, -z),
        (-x, y, -z),
        (-x, 0.0, z),
        (x, 0.0, z),
        (x, y, z),
        (-x, y, z),
    ] {
        s += &format!("v {px} {py} {pz}\n");
    }
    s += "vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n";
    s += "vn 0 0 -1\nvn 0 0 1\nvn -1 0 0\nvn 1 0 0\nvn 0 1 0\nvn 0 -1 0\n";
    for (f, n) in [
        ([1, 2, 3, 4], 1),
        ([6, 5, 8, 7], 2),
        ([5, 1, 4, 8], 3),
        ([2, 6, 7, 3], 4),
        ([4, 3, 7, 8], 5),
        ([5, 6, 2, 1], 6),
    ] {
        s += &format!(
            "f {}/1/{n} {}/2/{n} {}/3/{n} {}/4/{n}\n",
            f[0], f[1], f[2], f[3]
        );
    }
    s
}

fn cylinder_obj(r: f32, h: f32, seg: usize) -> String {
    let mut s = String::from("# generated cylinder\n");
    for i in 0..seg {
        let a = i as f32 / seg as f32 * std::f32::consts::TAU;
        s += &format!(
            "v {} 0 {}\nv {} {h} {}\n",
            r * a.cos(),
            r * a.sin(),
            r * a.cos(),
            r * a.sin()
        );
        s += &format!("vn {} 0 {}\n", a.cos(), a.sin());
        s += &format!(
            "vt {} 0\nvt {} 1\n",
            i as f32 / seg as f32,
            i as f32 / seg as f32
        );
    }
    for i in 0..seg {
        let j = (i + 1) % seg;
        let (a, b, c, d) = (2 * i + 1, 2 * j + 1, 2 * j + 2, 2 * i + 2);
        s += &format!(
            "f {a}/{a}/{} {b}/{b}/{} {c}/{c}/{} {d}/{d}/{}\n",
            i + 1,
            j + 1,
            j + 1,
            i + 1
        );
    }
    s
}
