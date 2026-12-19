# gdt-levels-voxel: level-editor formats and voxel worlds

Ten command-line tools (Rust, no `unsafe`) for game level pipelines. They read the
**Tiled** (TMJ) and **LDtk** JSON formats, convert between them through a neutral level
format, autotile and build collision for tile maps, and generate, mesh, compress, light
and raycast **voxel chunks**. They fit any genre.

Every tool has `--help`, prints a JSON report with `--json` and returns these exit codes:
`0` ok, `1` check failure, `2` usage, IO or parse error. When a tool takes `--seed`, the
same seed gives byte-identical output.

| Tool | What it does |
|---|---|
| `lvx-tiled` | Validates a Tiled JSON map. Handles CSV and base64 tile data (raw, zlib or gzip), infinite-map chunks, group layers, object layers (rect, point, ellipse, polygon, polyline, tile), tileset `firstgid` ranges and flip flags. Exports a normalized JSON file and a compact `LVXT` binary file. |
| `lvx-ldtk` | Validates an LDtk project: IntGrid sizes and undefined values, unknown layer or entity definitions, duplicate iids, missing or null required fields, dangling `EntityRef` / `Array<EntityRef>` targets, entities outside their level and level overlaps in `Free`/`GridVania` worlds. Exports every level in the neutral format. |
| `lvx-convert` | Converts between neutral, Tiled and LDtk. With `--roundtrip` it checks that neutral → Tiled (CSV, zlib, gzip) → neutral and neutral → LDtk → neutral are lossless. |
| `lvx-autotile` | Bitmask autotiling: `wang16` edge masks or `blob47` 8-neighbour masks with corner pruning. The rule validator reports bad keys, conflicting keys, unreachable masks and missing masks. Also writes rule templates and a mask preview PNG. |
| `lvx-collide` | Turns tile collision into geometry: a greedy rectangle merge, marching-squares contour polygons (with holes), merged slope surfaces and one-way platform segments. Checks for unsupported slopes, blocked one-way platforms and a shape budget. |
| `lvx-vox-gen` | Seeded voxel terrain: 3D-noise density, layered soil, water, spaghetti caves, ore veins, glowstone on cave floors and trees that stay consistent across chunk borders. Generates chunks in parallel (rayon) and writes `.lvxc` chunk files plus per-block statistics. |
| `lvx-vox-mesh` | Greedy meshing with per-vertex ambient occlusion and AO-aware quad triangulation. Writes OBJ files with vertex colours and compares naive and greedy face counts. |
| `lvx-vox-compress` | Benchmarks chunk compression with raw, RLE, palette + bit packing, sparse voxel octree, deflate and RLE + deflate. Every codec is decoded and checked against the input. |
| `lvx-vox-light` | Sunlight columns plus block-light BFS. Lighting updates incrementally on each edit (removal and re-propagation queues) and is checked against a full recompute. Reports timings and writes a light-slice PNG. |
| `lvx-vox-raycast` | Amanatides–Woo DDA for picking and line of sight. Checked against an exact brute-force search. Includes a throughput benchmark and a break/place block-edit simulation. |

## Formats

* **Neutral level** (`"format": "lvx-level"`): square tiles, a `width`×`height` grid and
  ordered layers, bottom layer first. A layer is either `{"kind": "grid", "name", "cells": [u32]}`
  or `{"kind": "entities", "name", "entities": [{id, type, x, y, w, h, props}]}`. Positions
  are in pixels.
* **Tiled export cells** (`lvx-tiled --export`): `0` means empty. Otherwise bits 0–19 hold
  the local tile id + 1, bits 20–22 the H/V/D flip flags, bit 23 the hex 120° rotation and
  bits 24–31 the tileset index (in `firstgid` order).
* **Neutral → Tiled**: tile layers keep their raw gids and get one synthetic tileset.
  Non-scalar properties are stored as string properties with `propertytype: "lvx-json"`.
  The level name is stored in the map property `lvx_name`.
* **Neutral → LDtk**: grid layers become IntGrid layers and entity layers become Entities
  layers. Entity and field definitions are inferred from the data. Iids are UUID-shaped and
  derived from `--seed`. LDtk needs whole-pixel entity positions, so fractional positions
  fail the round trip.
* **Chunk files** (`.lvxc`): `LVXC`, version byte `1`, u16 LE sizes x/y/z, then the
  zlib-compressed block bytes. Index = `x + sx*(z + sz*y)`, with y pointing up. Block ids:
  0 air, 1 stone, 2 dirt, 3 grass, 4 sand, 5 water, 6 log, 7 leaves, 8 coal, 9 iron,
  10 gold, 11 glowstone, 12 bedrock.

## Examples

```bash
cargo build --release
B=../target/release

$B/lvx-tiled fixtures/tiled/reed_marsh_zlib.tmj --export out/marsh.json --binary out/marsh.lvxt
$B/lvx-tiled fixtures/tiled/bad_crypt.tmj                  # exit 1, lists every problem
$B/lvx-ldtk fixtures/ldtk/thornwick_valley.ldtk --export out/world.json
$B/lvx-ldtk fixtures/ldtk/broken_valley.ldtk --json        # dangling ref, overlap, null field...
$B/lvx-convert fixtures/neutral/glass_arena.json --to ldtk -o out/arena.ldtk --seed 4 --roundtrip
$B/lvx-convert fixtures/ldtk/thornwick_valley.ldtk --level Thornwick_Ford --to tiled --encoding gzip -o out/ford.tmj
$B/lvx-autotile --template blob47 -o out/blob47.json
$B/lvx-autotile fixtures/autotile/cliffs.txt --rules out/blob47.json -o out/tiles.json --png out/masks.png
$B/lvx-autotile --rules fixtures/autotile/rules_broken.json # exit 1: conflicts, missing masks
$B/lvx-collide fixtures/collide/foundry.txt --tile-size 16 -o out/collision.json
$B/lvx-vox-gen -o out/world --chunks 4x4 --size 32 --height 64 --seed 7
$B/lvx-vox-mesh out/world/chunk_0_0.lvxc -o out/chunk.obj --naive-out out/naive.obj --bench 20
$B/lvx-vox-compress out/world/chunk_*.lvxc --iters 5
$B/lvx-vox-light out/world/chunk_0_0.lvxc --edits 2000 --verify-every 50 --timing --png out/light.png
$B/lvx-vox-raycast out/world/chunk_0_0.lvxc --rays 1000000 --verify 1000 --timing
```

The hot paths have a `--reference` flag (`lvx-vox-mesh`, `lvx-vox-light`,
`lvx-vox-raycast`) that runs the unoptimized implementation. Its output is identical to
the optimized one. See [BENCHMARKS.md](BENCHMARKS.md).

## Tests

```bash
cargo test                                  # 23 unit tests
cargo clippy --all-targets -- -D warnings
scripts/smoke.sh                            # builds, runs every tool, prints "N checks passed"
```

`fixtures/` holds small original sample maps in the public Tiled TMJ and LDtk JSON formats.
It has passing inputs and at least one failing input for each checker. Smoke-test output
goes to `out/`.
