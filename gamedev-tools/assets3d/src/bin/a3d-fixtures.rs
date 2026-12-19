//! Generate the deterministic test fixtures (glTF/GLB, OBJ/MTL, PNG, KTX2).

use clap::Parser;
use gdt_assets3d::common::{
    base64_encode, finish, png_bytes, save_png, write_bytes, Rgba8, Rng, V3,
};
use gdt_assets3d::gltf::{Gltf, GltfBuilder, TriMesh};
use gdt_assets3d::ktx2::{build_mips, encode_level, write_ktx2, TexFormat};
use gdt_assets3d::tangent_check::generate_tangents;
use serde_json::json;
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Generate deterministic fixtures for the a3d-* tools",
    long_about = "Writes valid and deliberately broken glTF/GLB, OBJ/MTL, PNG and KTX2 inputs. Output is \
byte-identical for a given --seed. --bench-size also writes a large synthetic PNG for encoder \
benchmarks.\n\nExit codes: 0 ok, 2 usage/IO error."
)]
struct Cli {
    #[arg(long, default_value = "fixtures")]
    out_dir: PathBuf,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Also write a SIZE x SIZE benchmark PNG to --bench-out.
    #[arg(long)]
    bench_size: Option<u32>,
    #[arg(long, default_value = "out/bench.png")]
    bench_out: PathBuf,
}

fn checker(n: u32) -> Rgba8 {
    let mut img = Rgba8::new(n, n);
    for y in 0..n {
        for x in 0..n {
            let c = if ((x / 4) + (y / 4)) % 2 == 0 {
                220
            } else {
                60
            };
            img.set(x, y, [c, c / 2 + 40, 255 - c, 255]);
        }
    }
    img
}

fn cube_mesh() -> TriMesh {
    let mut t = TriMesh {
        normals: Some(Vec::new()),
        uvs: Some(Vec::new()),
        ..Default::default()
    };
    let faces: [(V3, V3, V3); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ];
    for (n, u, v) in faces {
        let base = t.positions.len() as u32;
        for (su, sv) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let p = [
                (n[0] + u[0] * su + v[0] * sv) * 0.5,
                (n[1] + u[1] * su + v[1] * sv) * 0.5,
                (n[2] + u[2] * su + v[2] * sv) * 0.5,
            ];
            t.positions.push(p);
            t.normals.as_mut().unwrap().push(n);
            t.uvs
                .as_mut()
                .unwrap()
                .push([(su + 1.0) * 0.5, 1.0 - (sv + 1.0) * 0.5]);
        }
        t.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let tg = generate_tangents(
        &t.positions,
        t.normals.as_ref().unwrap(),
        t.uvs.as_ref().unwrap(),
        &t.indices,
    );
    t.tangents = Some(tg);
    t
}

/// Welded UV sphere with poles as single triangles.
fn sphere_mesh(rings: u32, segs: u32) -> TriMesh {
    let mut t = TriMesh {
        normals: Some(Vec::new()),
        uvs: Some(Vec::new()),
        ..Default::default()
    };
    for i in 0..=rings {
        let th = PI * i as f32 / rings as f32;
        for j in 0..=segs {
            let ph = 2.0 * PI * j as f32 / segs as f32;
            let n = [th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin()];
            t.positions.push(n);
            t.normals.as_mut().unwrap().push(n);
            t.uvs
                .as_mut()
                .unwrap()
                .push([j as f32 / segs as f32, i as f32 / rings as f32]);
        }
    }
    let w = segs + 1;
    for i in 0..rings {
        for j in 0..segs {
            let a = i * w + j;
            if i != 0 {
                t.indices.extend_from_slice(&[a, a + 1, a + w]);
            }
            if i != rings - 1 {
                t.indices.extend_from_slice(&[a + 1, a + w + 1, a + w]);
            }
        }
    }
    t
}

/// Explode into per-triangle vertices and shuffle triangle order.
fn unweld_shuffle(m: &TriMesh, rng: &mut Rng) -> TriMesh {
    let mut tris: Vec<[u32; 3]> = m
        .indices
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    rng.shuffle(&mut tris);
    let mut t = TriMesh {
        normals: Some(Vec::new()),
        uvs: Some(Vec::new()),
        ..Default::default()
    };
    for tri in tris {
        for v in tri {
            let v = v as usize;
            t.indices.push(t.positions.len() as u32);
            t.positions.push(m.positions[v]);
            t.normals
                .as_mut()
                .unwrap()
                .push(m.normals.as_ref().unwrap()[v]);
            t.uvs.as_mut().unwrap().push(m.uvs.as_ref().unwrap()[v]);
        }
    }
    t
}

fn finish_scene(b: &mut GltfBuilder, roots: &[usize]) {
    b.push("scenes", json!({"nodes": roots}));
    b.json.insert("scene".into(), json!(0));
}

fn cube_glb() -> anyhow::Result<Vec<u8>> {
    let mut b = GltfBuilder::new("gdt-assets3d a3d-fixtures");
    let img = b.add_png(&png_bytes(&checker(16))?);
    b.push("samplers", json!({"magFilter": 9728, "minFilter": 9728}));
    b.push("textures", json!({"source": img, "sampler": 0}));
    b.push(
        "materials",
        json!({"name": "crate", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.0}}),
    );
    let p = b.add_trimesh(&cube_mesh(), Some(0));
    b.push("meshes", json!({"name": "cube", "primitives": [p]}));
    b.push("nodes", json!({"mesh": 0, "name": "cube"}));
    finish_scene(&mut b, &[0]);
    Ok(b.finish())
}

fn sphere_unopt(rng: &mut Rng) -> Vec<u8> {
    let mut b = GltfBuilder::new("gdt-assets3d a3d-fixtures");
    let red = json!({"pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.1, 0.1, 1.0], "roughnessFactor": 0.5}});
    b.push("materials", red.clone());
    b.push("materials", red); // duplicate
    b.push("materials", json!({"name": "unused"}));
    let sphere = unweld_shuffle(&sphere_mesh(12, 24), rng);
    let p0 = b.add_trimesh(&sphere, Some(0));
    b.push("meshes", json!({"name": "sphere", "primitives": [p0]}));
    let small = unweld_shuffle(&sphere_mesh(4, 8), rng);
    let p1 = b.add_trimesh(&small, Some(1));
    b.push("meshes", json!({"name": "moon", "primitives": [p1]}));
    b.push(
        "nodes",
        json!({"mesh": 0, "name": "planet", "children": [1]}),
    );
    b.push("nodes", json!({"mesh": 1, "name": "moon", "translation": [2.0, 0.0, 0.0], "scale": [0.3, 0.3, 0.3]}));
    b.push("nodes", json!({"name": "orphan"}));
    finish_scene(&mut b, &[0]);
    b.finish()
}

/// Welded sphere with shuffled triangle order (poor vertex-cache locality).
fn sphere_shuffled(rng: &mut Rng) -> Vec<u8> {
    let mut m = sphere_mesh(16, 32);
    let mut tris: Vec<[u32; 3]> = m
        .indices
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    rng.shuffle(&mut tris);
    m.indices = tris.iter().flatten().copied().collect();
    let mut b = GltfBuilder::new("gdt-assets3d a3d-fixtures");
    let p = b.add_trimesh(&m, None);
    b.push("meshes", json!({"name": "sphere", "primitives": [p]}));
    b.push("nodes", json!({"mesh": 0}));
    finish_scene(&mut b, &[0]);
    b.finish()
}

fn scene_gltf() -> anyhow::Result<String> {
    let mut b = GltfBuilder::new("gdt-assets3d a3d-fixtures");
    b.push(
        "materials",
        json!({"name": "grey", "pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.5, 0.5, 1.0]}}),
    );
    let mut cube = cube_mesh();
    cube.tangents = None;
    let p = b.add_trimesh(&cube, Some(0));
    b.push("meshes", json!({"name": "box", "primitives": [p]}));
    b.push("nodes", json!({"name": "root", "children": [1, 2, 3]}));
    for i in 0..3 {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        b.push(
            "nodes",
            json!({"mesh": 0, "translation": [i as f32 * 2.0, 0.0, 0.0], "rotation": [0.0, s, 0.0, s]}),
        );
    }
    b.push(
        "nodes",
        json!({"name": "camera", "camera": 0, "translation": [2.0, 1.0, 8.0]}),
    );
    b.push(
        "cameras",
        json!({"type": "perspective", "perspective": {"yfov": 0.8, "znear": 0.1}}),
    );
    let input = b.add_f32(&[0.0, 1.0, 2.0], 1, true);
    let output = b.add_f32(&[0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0], 3, false);
    b.push(
        "animations",
        json!({"name": "bounce", "samplers": [{"input": input, "output": output}],
               "channels": [{"sampler": 0, "target": {"node": 1, "path": "translation"}}]}),
    );
    finish_scene(&mut b, &[0, 4]);
    let glb = b.finish();
    let mut g = Gltf::from_bytes(&glb, Path::new("."))?;
    let bin = g.buffers[0].take().unwrap_or_default();
    g.json["buffers"][0]["uri"] = json!(format!(
        "data:application/octet-stream;base64,{}",
        base64_encode(&bin)
    ));
    Ok(serde_json::to_string_pretty(&g.json)?)
}

fn broken_glb(cube: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut g = Gltf::from_bytes(cube, Path::new("."))?;
    let ia = g.json["meshes"][0]["primitives"][0]["indices"]
        .as_u64()
        .unwrap_or(0) as usize;
    let mut idx = g.read_u32(ia)?;
    idx[4] = 999; // index out of range
    g.write_u32(ia, &idx)?;
    let pa = g.json["meshes"][0]["primitives"][0]["attributes"]["NORMAL"]
        .as_u64()
        .unwrap_or(0) as usize;
    g.json["accessors"][pa]["count"] = json!(500); // accessor out of bounds + count mismatch
    g.json["meshes"][0]["primitives"][0]["material"] = json!(7); // dangling material
    g.json["nodes"] = json!([{"mesh": 0, "children": [1]}, {"name": "loop", "children": [0]}]); // cycle
    Ok(g.to_glb()?)
}

fn bad_tangents_glb() -> Vec<u8> {
    let mut t = TriMesh {
        normals: Some(Vec::new()),
        uvs: Some(Vec::new()),
        ..Default::default()
    };
    let n = 6u32;
    for y in 0..=n {
        for x in 0..=n {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            t.positions.push([fx, fy, 0.1 * (fx * PI).sin()]);
            t.normals
                .as_mut()
                .unwrap()
                .push(gdt_assets3d::common::normalize([
                    -0.1 * PI * (fx * PI).cos(),
                    0.0,
                    1.0,
                ]));
            t.uvs.as_mut().unwrap().push([fx, 1.0 - fy]);
        }
    }
    for y in 0..n {
        for x in 0..n {
            let a = y * (n + 1) + x;
            t.indices
                .extend_from_slice(&[a, a + 1, a + n + 1, a + 1, a + n + 2, a + n + 1]);
        }
    }
    let mut tg = generate_tangents(
        &t.positions,
        t.normals.as_ref().unwrap(),
        t.uvs.as_ref().unwrap(),
        &t.indices,
    );
    tg[5][3] = 0.5; // bad w
    tg[9][3] = -tg[9][3]; // flipped handedness
    let nrm = t.normals.as_ref().unwrap()[12];
    tg[12] = [nrm[0], nrm[1], nrm[2], 1.0]; // tangent parallel to normal
    tg[20] = [2.0, 0.0, 0.0, 1.0]; // non-unit
    t.normals.as_mut().unwrap()[30] = [0.0, 0.0, 3.0]; // non-unit normal
    t.tangents = Some(tg);
    let mut b = GltfBuilder::new("gdt-assets3d a3d-fixtures");
    let p = b.add_trimesh(&t, None);
    b.push("meshes", json!({"name": "wavy", "primitives": [p]}));
    b.push("nodes", json!({"mesh": 0}));
    finish_scene(&mut b, &[0]);
    b.finish()
}

fn images(rng: &mut Rng) -> (Rgba8, Rgba8, Rgba8) {
    let s = 64u32;
    let mut grad = Rgba8::new(s, s);
    let mut noise = Rgba8::new(s, s);
    let mut alpha = Rgba8::new(s, s);
    for y in 0..s {
        for x in 0..s {
            let (fx, fy) = (x as f32 / s as f32, y as f32 / s as f32);
            let d = ((fx - 0.6).powi(2) + (fy - 0.4).powi(2)).sqrt();
            let blob = (1.0 - (d * 3.0).min(1.0)) * 120.0;
            grad.set(
                x,
                y,
                [
                    (fx * 200.0 + blob) as u8,
                    (fy * 220.0) as u8,
                    (120.0 + blob * 0.5) as u8,
                    255,
                ],
            );
            noise.set(
                x,
                y,
                [
                    rng.below(256) as u8,
                    rng.below(256) as u8,
                    rng.below(256) as u8,
                    255,
                ],
            );
            let a = if (8..20).contains(&x) && (8..20).contains(&y) {
                0
            } else {
                (fy * 255.0) as u8
            };
            alpha.set(
                x,
                y,
                [(fx * 255.0) as u8, 128, (255.0 - fy * 255.0) as u8, a],
            );
        }
    }
    (grad, noise, alpha)
}

fn bench_image(size: u32, rng: &mut Rng) -> Rgba8 {
    let mut img = Rgba8::new(size, size);
    let circles: Vec<(f32, f32, f32, [f32; 3])> = (0..40)
        .map(|_| {
            (
                rng.f32(),
                rng.f32(),
                0.02 + rng.f32() * 0.15,
                [rng.f32() * 255.0, rng.f32() * 255.0, rng.f32() * 255.0],
            )
        })
        .collect();
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 / size as f32, y as f32 / size as f32);
            let mut c = [
                fx * 180.0 + 30.0,
                fy * 160.0 + 40.0,
                (fx + fy) * 60.0 + 50.0,
            ];
            for &(cx, cy, r, col) in &circles {
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                if d < r {
                    let k = 1.0 - d / r;
                    for i in 0..3 {
                        c[i] = c[i] * (1.0 - k) + col[i] * k;
                    }
                }
            }
            let n = (rng.f32() - 0.5) * 24.0;
            img.set(
                x,
                y,
                [
                    (c[0] + n).clamp(0.0, 255.0) as u8,
                    (c[1] + n).clamp(0.0, 255.0) as u8,
                    (c[2] + n).clamp(0.0, 255.0) as u8,
                    255,
                ],
            );
        }
    }
    img
}

const CUBE_OBJ: &str = "# a3d-fixtures cube\nmtllib cube.mtl\no cube\n\
v -0.5 -0.5 0.5\nv 0.5 -0.5 0.5\nv 0.5 0.5 0.5\nv -0.5 0.5 0.5\n\
v -0.5 -0.5 -0.5\nv 0.5 -0.5 -0.5\nv 0.5 0.5 -0.5\nv -0.5 0.5 -0.5\n\
vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
vn 0 0 1\nvn 0 0 -1\nvn 1 0 0\nvn -1 0 0\nvn 0 1 0\nvn 0 -1 0\n\
usemtl crate\n\
f 1/1/1 2/2/1 3/3/1 4/4/1\nf 6/1/2 5/2/2 8/3/2 7/4/2\nf 2/1/3 6/2/3 7/3/3 3/4/3\n\
f 5/1/4 1/2/4 4/3/4 8/4/4\nf 4/1/5 3/2/5 7/3/5 8/4/5\nf 5/1/6 6/2/6 2/3/6 1/4/6\n";

const CUBE_MTL: &str = "newmtl crate\nKd 0.8 0.7 0.6\nNs 50\nd 1.0\nmap_Kd checker.png\n";

/// Smooth-shaded (no vn) pyramid with a missing material.
const PYRAMID_OBJ: &str = "mtllib missing.mtl\nv 0 1 0\nv -1 0 -1\nv 1 0 -1\nv 1 0 1\nv -1 0 1\n\
usemtl stone\nf 1 2 5\nf 1 5 4\nf 1 4 3\nf 1 3 2\nf 2 3 4 5\nl 1 2\n";

const BAD_OBJ: &str = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\nf 1 2 9\n";

fn run(cli: Cli) -> anyhow::Result<bool> {
    let d = &cli.out_dir;
    let mut rng = Rng::new(cli.seed);
    let cube = cube_glb()?;
    write_bytes(&d.join("cube.glb"), &cube)?;
    write_bytes(&d.join("sphere_unopt.glb"), &sphere_unopt(&mut rng))?;
    write_bytes(&d.join("sphere_shuffled.glb"), &sphere_shuffled(&mut rng))?;
    write_bytes(&d.join("scene.gltf"), scene_gltf()?.as_bytes())?;
    write_bytes(&d.join("broken.glb"), &broken_glb(&cube)?)?;
    write_bytes(&d.join("bad_tangents.glb"), &bad_tangents_glb())?;
    write_bytes(&d.join("cube.obj"), CUBE_OBJ.as_bytes())?;
    write_bytes(&d.join("cube.mtl"), CUBE_MTL.as_bytes())?;
    write_bytes(&d.join("pyramid.obj"), PYRAMID_OBJ.as_bytes())?;
    write_bytes(&d.join("bad.obj"), BAD_OBJ.as_bytes())?;
    save_png(&d.join("checker.png"), &checker(16))?;
    let (grad, noise, alpha) = images(&mut rng);
    save_png(&d.join("gradient.png"), &grad)?;
    save_png(&d.join("noise.png"), &noise)?;
    save_png(&d.join("alpha.png"), &alpha)?;
    let small = checker(16);
    let levels: Vec<Vec<u8>> = build_mips(&small, 0)
        .iter()
        .map(|m| encode_level(m, TexFormat::Rgba8))
        .collect();
    let mut ktx = write_ktx2(TexFormat::Rgba8, 16, 16, &levels, "a3d-fixtures");
    ktx[88..96].copy_from_slice(&999u64.to_le_bytes()); // level 0 byteLength corrupted
    write_bytes(&d.join("bad.ktx2"), &ktx)?;
    println!("wrote fixtures to {}", d.display());
    if let Some(s) = cli.bench_size {
        let img = bench_image(s.clamp(16, 8192), &mut Rng::new(cli.seed ^ 0xBE4C));
        save_png(&cli.bench_out, &img)?;
        println!(
            "wrote benchmark image {} ({s}x{s})",
            cli.bench_out.display()
        );
    }
    Ok(true)
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
