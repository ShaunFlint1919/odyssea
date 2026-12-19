# gdt-graphics: rendering / graphics tools

Genre-agnostic command-line tools for game rendering pipelines, written in Rust.
This is one Cargo workspace (`gdt-graphics`): a library with one module per tool plus
`common`, and thin clap front-ends in `src/bin/`.

```sh
cargo build                 # binaries land in ../target/debug/ (shared target dir)
scripts/smoke.sh            # builds, runs every tool on fixtures/, asserts exit codes
```

All tools follow the same conventions:

- `--help` on every binary and subcommand; `--json` for machine-readable output where useful.
- Exit codes: **0** ok · **1** the tool found problems (validation / budget failure) · **2** usage, IO or parse error.
- Deterministic: no hidden randomness. `gfx-fixtures` takes `--seed` and its output is byte-identical between runs.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `gfx-shader-lint` | Resolves `#include`/`#import` in WGSL/GLSL (cycles, missing files, include-once), computes std140/std430/WGSL buffer layouts, finds binding collisions, unused bindings and implicit padding | include cycle, missing include, binding collision, invalid uniform array stride (WGSL), unknown type; with `--strict` also unused bindings / implicit padding |
| `gfx-mipgen` | PNG → full mip chain in linear light with premultiplied alpha (box or Kaiser-windowed sinc), optional alpha-test coverage preservation; reports memory for RGBA8/RGBA16F/BC1/BC3/BC7/ASTC 4×4/6×6/8×8 | `--require-pow2` and the image is NPOT, or the chain exceeds `--budget-kb` in `--format` |
| `gfx-normal-bake` | `bake`: heightmap → tangent-space normal map (Sobel/Scharr/central, strength, clamp/repeat/mirror, OpenGL/DirectX green). `check`: validates a normal map | `check`: decoded vectors not unit length (beyond `--tolerance`) or facing inward |
| `gfx-sprite-pack` | `pack`: MaxRects (best short side fit) atlas packing with trimming, padding, edge extrusion and duplicate aliasing → PNG + JSON frames. `slice`: grid sheet → frames JSON (+ optional per-cell PNGs) | sprites do not fit in `--max-size`; grid does not tile the sheet exactly |
| `gfx-palette` | `quantize`: median-cut palette (or fixed `--palette`), Floyd–Steinberg (serpentine) or ordered Bayer dither, MSE/PSNR. `check`: palette compliance for pixel art (`.hex`, GIMP `.gpl`, JSON) | `check`: any opaque pixel is off-palette |
| `gfx-lod` | Garland–Heckbert quadric edge-collapse simplification (optimal placement, boundary planes, link condition, flip rejection) to target ratios; measures deviation per LOD | any LOD deviates more than `--max-error-pct` of the bbox diagonal |
| `gfx-uv-check` | Lightmap UV validation: fixed-point texel-centre rasterisation with a top-left fill rule to count overlaps, out-of-range UVs, zero-area and mirrored triangles, area-weighted texel-density variance | overlaps above `--max-overlap`, UVs outside [0,1] (unless `--allow-tiling`), missing/degenerate UVs, density CV above `--max-density-cv` |
| `gfx-gpu-budget` | Scene JSON → VRAM (textures with mips/format/LOD bias, meshes, render targets with MSAA), draw calls (materials, instancing, shadow cascades), triangles and overdraw per platform tier (built-in or TOML) | any metric of any evaluated tier is over budget |
| `gfx-lut` | `gen`: 3D LUT (`.cube`) from exposure, log contrast, saturation, lift/gamma/gain, white balance (Planckian CCT + Bradford adaptation) and tint. `apply`: tetrahedral interpolation on a PNG. `check`: validates `.cube` | `check`: malformed header, wrong entry count, non-finite values; with `--strict-range` values outside the domain |
| `gfx-sdf` | Mask (alpha or luma) → signed distance field via exact Felzenszwalb–Huttenlocher EDT or 8SSEDT, with spread and output size | shape is closer to the border than `--spread` (the field would be clipped), unless `--allow-clip` |
| `gfx-fixtures` | Helper: regenerates the PNG/OBJ fixtures deterministically (`--seed`) | — |

## Examples

```sh
B=../target/debug

# Shaders
$B/gfx-shader-lint fixtures/shaders/ok/main.wgsl --layout --strict
$B/gfx-shader-lint fixtures/shaders/bad/layout.wgsl --json            # exit 1
$B/gfx-shader-lint shaders/pbr.frag -I shaders/include --lang glsl

# Textures
$B/gfx-mipgen fixtures/png/foliage.png -o out/mips --coverage 0.5 --format BC7 --budget-kb 64
$B/gfx-normal-bake bake fixtures/png/heightmap.png -o out/normal.png --strength 8 --wrap repeat --directx
$B/gfx-normal-bake check out/normal.png
$B/gfx-sprite-pack pack fixtures/sprites -o out/atlas.png --padding 2 --extrude 1 --max-size 1024
$B/gfx-sprite-pack slice fixtures/png/sheet.png --cell 16x16 -o out/sheet.json --export-dir out/cells
$B/gfx-palette quantize fixtures/png/gradient.png -o out/quant.png --colors 8 --dither floyd-steinberg
$B/gfx-palette check fixtures/png/pixel_bad.png --palette fixtures/palette.hex   # exit 1
$B/gfx-sdf fixtures/png/glyph.png -o out/glyph_sdf.png --size 32 --spread 6 --method exact

# Meshes
$B/gfx-lod fixtures/obj/sphere.obj --ratios 0.5,0.25,0.1 -o out/lod --max-error-pct 5
$B/gfx-uv-check fixtures/obj/lightmap_ok.obj --resolution 512 --max-density-cv 0.3

# Budgets and grading
$B/gfx-gpu-budget fixtures/scenes/level_ok.json --only console,pc-high
$B/gfx-gpu-budget fixtures/scenes/level_heavy.json --tiers fixtures/scenes/tiers.toml --json
$B/gfx-lut gen -o out/warm.cube --params fixtures/lut/warm_film.toml --size 33 --exposure 0.5
$B/gfx-lut apply out/warm.cube fixtures/png/gradient.png -o out/graded.png
$B/gfx-lut check fixtures/lut/broken.cube                               # exit 1
```

## Input formats

- **Scene JSON** (`gfx-gpu-budget`): `textures[]` (`name, width, height, format, mips?, count?, layers?, streamable?`),
  `meshes[]` (`name, vertices, triangles, vertex_stride?, index_bytes?, instances?, materials?, instanced?, casts_shadows?, transparent_coverage?`),
  `render_targets[]` (`name, format, scale? | width+height, msaa?`), `particles[]` (`name, max_particles, screen_coverage, layers?`).
  Formats: `RGBA8, RGBA16F, BC1, BC3, BC7, ASTC4x4, ASTC6x6, ASTC8x8`.
- **Tier TOML**: `[[tier]]` tables with `name, width, height, vram_mb, draw_calls, triangles, overdraw, shadow_cascades?, texture_lod_bias?`.
- **Grade TOML** (`gfx-lut gen --params`): `exposure, contrast, pivot, saturation, lift[3], gamma[3], gain[3], temperature, tint` (unknown keys rejected).
- **OBJ**: `v`, `vt`, `f` (polygons fan-triangulated, negative indices supported).

## Fixtures

`fixtures/` holds hand-written text inputs (shaders, scenes, tiers, grades, a broken `.cube`) and PNG/OBJ
files produced by `gfx-fixtures` (about 60 KB total). Every validator has at least one input that must fail:
`shaders/bad/*`, `png/npot.png`, `png/bad_normal.png`, `png/pixel_bad.png`, `png/glyph_edge.png`,
`obj/lightmap_bad.obj`, `scenes/level_heavy.json`, `lut/broken.cube`, `lut/bad_grade.toml`.
The smoke test regenerates the binary fixtures into `out/` and checks they are byte-identical to the committed ones.

## Known gaps

- `gfx-lod` simplifies positions only; UVs and normals are dropped (no attribute-aware quadrics).
- `gfx-shader-lint` is a lightweight parser, not a full WGSL/GLSL front-end: declarations are found
  textually, preprocessor conditionals (`#ifdef`) are not evaluated, and f16 types are treated as 32-bit.
- `gfx-sprite-pack` does not rotate sprites.
- `gfx-mipgen` reports block-compressed sizes but does not encode BCn/ASTC data.
- `gfx-gpu-budget` overdraw is a coarse estimate (opaque pass + transparent / particle coverage).
