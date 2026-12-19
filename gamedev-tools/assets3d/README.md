# gdt-assets3d — 3D asset interchange & GPU texture compression tools

Genre-agnostic command-line tools for glTF 2.0 / GLB, Wavefront OBJ, BC1/BC3
(DXT), ETC1/ETC2, KTX/KTX2 containers, vertex-cache optimisation, meshlets
and tangent frames. Pure Rust (`unsafe_code = "forbid"`), no codec or glTF
crates: every format reader/writer and algorithm is implemented here.

All tools share one convention:

| exit code | meaning |
|---|---|
| 0 | ok / check passed |
| 1 | the check failed (invalid file, budget exceeded, PSNR too low, ...) |
| 2 | usage, IO or parse error |

Every tool has `--help`; reporting tools take `--json` for machine-readable
output. Randomness (fixtures, the vcache random baseline) is driven by an
explicit `--seed` (SplitMix64, no `rand`).

## Tools

| binary | what it does | fails (exit 1) when |
|---|---|---|
| `a3d-gltf-validate` | glTF/GLB validator: GLB container, required properties, buffer/bufferView/accessor bounds, stride and alignment, attribute types/counts, index range and restart values, accessor min/max vs data, node cycles / multiple parents / non-root scene nodes, material, texture, image, animation and skin references, unused resources | any error (any warning with `--strict`) |
| `a3d-gltf-inspect` | scene-instanced draw calls, triangles, vertices, world bounds, materials, texture memory (PNG/JPEG headers, RGBA8 + mips), animation channels/keyframes, skins; per-mesh and per-image breakdown | a `--max-draw-calls/--max-triangles/--max-vertices/--max-texture-mb` budget is exceeded |
| `a3d-gltf-optimize` | prune unreachable nodes and unused meshes/materials/textures/images/samplers, merge identical materials, weld bit-identical vertices, Forsyth vertex-cache reorder, fetch-order vertex remap, optional `KHR_mesh_quantization` (int8 normals/tangents, uint16 UVs), rewrite a single-buffer GLB; re-reads the output and verifies the triangle set | the written geometry differs from the input (or quantised normals err > 2°) |
| `a3d-obj2gltf` | OBJ+MTL → GLB: fan triangulation, negative indices, per-material primitives with vertex de-duplication, smooth normals when missing, angle-weighted (MikkTSpace-style) tangents, MTL → PBR (Kd, d/Tr, Ns→roughness, Ke, map_Kd, map_bump) | `--strict` and warnings (missing MTL/material, ignored statements) |
| `a3d-bc1` | BC1/BC3 (DXT1/DXT5) encoder: principal-axis range fit or exhaustive integer cluster fit (all 969 ordered 4-cluster splits), BC1 3-colour+transparent mode, BC3 alpha block (both interpolation modes); DDS writer/reader, decoder, PSNR | RGB PSNR < `--min-psnr` |
| `a3d-etc2` | ETC1/ETC2 RGB encoder (individual + differential modes, both flips, ±1 base search over 8 tables, ETC2 planar least-squares), full ETC2 RGB decoder (incl. T/H modes), KTX 1.1 container, per-mode histogram, PSNR | RGB PSNR < `--min-psnr` |
| `a3d-ktx2` | KTX2 `create` (box-filtered mip chain; RGBA8, BC1, BC3, ETC2; DFD; KTXwriter key), `validate` (header, level index bounds/size/alignment/order, DFD basics, KVD), `extract` (decode a level to PNG) | validation errors |
| `a3d-vcache` | FIFO post-transform cache ACMR/ATVR, Forsyth reorder, seeded random-order baseline, overdraw ratio from a 6-view software rasteriser; `-o` writes reordered index buffers | ACMR > `--max-acmr` or overdraw > `--max-overdraw` |
| `a3d-meshlet` | meshlet builder (vertex/triangle limits, adjacency-greedy with compactness + normal-cone weighting), Ritter bounding spheres, normal cones, coverage/limit verification, JSON export | triangle fill < `--min-fill` or verification fails |
| `a3d-tangent-check` | normal/tangent validation (unit length, orthogonality, w = ±1, handedness vs UV winding, mixed-handedness triangles, mirrored/degenerate UV triangles) and `--fix` (normalise, Gram–Schmidt, recompute w, or `--regenerate`) | frame errors (in the fixed output when `--fix` is used) |
| `a3d-fixtures` | writes the deterministic fixtures (and a benchmark PNG with `--bench-size`) | — |

Tangent space follows the glTF convention: UV `v` points down the image and
the bitangent is `cross(N, T.xyz) * T.w` pointing to decreasing `v`, so an
unmirrored mapping has `w = +1`.

## Examples

```bash
cargo build --release
B=../target/release            # shared target dir (see ../.cargo/config.toml)

$B/a3d-fixtures --out-dir fixtures --seed 42
$B/a3d-gltf-validate fixtures/broken.glb            # exit 1, lists NODE_LOOP, ...
$B/a3d-gltf-inspect fixtures/scene.gltf --max-draw-calls 100 --json
$B/a3d-gltf-optimize fixtures/sphere_unopt.glb -o out/sphere.glb --quantize
$B/a3d-obj2gltf fixtures/cube.obj -o out/cube.glb --strict
$B/a3d-bc1 encode fixtures/gradient.png -o out/g.dds --format bc1 --method cluster --min-psnr 36
$B/a3d-bc1 decode out/g.dds -o out/g.png
$B/a3d-etc2 encode fixtures/gradient.png -o out/g.ktx --min-psnr 40
$B/a3d-ktx2 create fixtures/gradient.png -o out/g.ktx2 --format bc3
$B/a3d-ktx2 validate out/g.ktx2 && $B/a3d-ktx2 extract out/g.ktx2 --level 1 -o out/l1.png
$B/a3d-vcache fixtures/sphere_shuffled.glb --max-acmr 1.0 -o out/sphere_vc.glb
$B/a3d-meshlet out/sphere_vc.glb --max-vertices 64 --max-triangles 124 -o out/meshlets.json
$B/a3d-tangent-check fixtures/bad_tangents.glb --fix out/fixed.glb
```

## Fixtures

`fixtures/` is produced by `a3d-fixtures --seed 42` (byte-identical; the
smoke test regenerates and diffs it). Passing inputs: `cube.glb` (textured,
embedded PNG, tangents), `scene.gltf` (data-URI buffer, hierarchy, camera,
animation), `sphere_unopt.glb` (unwelded, shuffled, duplicate/unused
materials, orphan node), `sphere_shuffled.glb` (welded, cache-hostile order),
`cube.obj`/`cube.mtl`, `pyramid.obj` (no normals, missing MTL),
`gradient.png`, `alpha.png`, `checker.png`. Failing inputs: `broken.glb`
(out-of-bounds accessor, index 999, dangling material, node cycle),
`bad_tangents.glb`, `bad.obj`, `bad.ktx2` (corrupted level length),
`noise.png` (fails PSNR floors).

## Checks

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh        # builds, runs every tool, asserts exit codes, prints "N checks passed"
```

Encoder performance is tracked in [BENCHMARKS.md](BENCHMARKS.md):
`scripts/bench.sh [SIZE] [ROUNDS]` times the pre-optimisation search
(`a3d-bc1 --method cluster-ref`, `a3d-etc2 --reference`) against the
optimised one and asserts byte-identical output.

## Known gaps

- ETC2: T and H modes are decoded but not searched by the encoder; no EAC /
  ETC2 alpha (RGBA8_ETC2_EAC) or punch-through alpha.
- BC: no BC4/5/7; cluster fit does not iterate the principal axis.
- KTX2: no supercompression (Basis/zstd), cube maps and arrays are validated
  only structurally.
- glTF: no Draco/meshopt decompression; `a3d-gltf-optimize` copies morph
  targets and non-triangle primitives verbatim and rejects sparse non-float
  accessors; quantisation leaves positions as FLOAT.
