# gdt-graphics benchmarks

All numbers are wall-clock medians of 5 back-to-back runs. They were taken with
`scripts/bench.sh 5` using the `bench-fast` profile (thin LTO), with the
baseline binaries and the optimized binaries run one after the other. The
4-core machine was shared with other builds (load average 5–6), so expect
±10% noise. Small differences were re-checked with alternating A/B user+sys
timings.

**Outputs are byte-identical.** Every PNG, OBJ, `.cube`, JSON and stdout file
of every workload below was compared with `diff -r` against the baseline build
(stdout only had the output directory masked). The smoke script's `out/`
matches the pre-optimization `out/` byte for byte. No floating-point operation
was reordered. Every shortcut either returns the identical value (tables and
memo caches of the same function on the same input bits, exact integer
arithmetic) or prunes work only when that work provably cannot change the
result. Pruning bounds carry safety margins many orders of magnitude above
rounding error. Unit tests compare each fast path bit-for-bit against a copy of
the original code.

Reproduce: `scripts/bench.sh [RUNS] [WORK_DIR] [BIN_DIR] [OUT_DIR]`. The script
generates the inputs on first use (Python with numpy and Pillow).

| tool / workload | input | before | after | speedup |
|---|---|---:|---:|---:|
| `gfx-lod` (3 LODs + error measurement) | 200k-triangle UV sphere | 22.59 s | 0.70 s | **32.3×** |
| `gfx-palette quantize -c 64` (median cut + Floyd–Steinberg) | 4096² RGBA | 9.76 s | 2.48 s | **3.9×** |
| `gfx-palette quantize -c 16` (default) | 4096² RGBA | 4.71 s | 2.42 s | 1.9× (A/B user+sys) |
| `gfx-sprite-pack pack` | 1530 sprites (8–72 px) | 0.80 s | 0.21 s | **3.8×** |
| `gfx-normal-bake bake` | 4096² heightmap | 1.79 s | 0.85 s | **2.1×** |
| `gfx-lut apply` | 4096², 33³ LUT | 1.76 s | 1.04 s | 1.7× |
| `gfx-sdf` exact EDT (`--size 1024`) | 4096² glyph mask | 1.80 s | 1.08 s | 1.7× |
| `gfx-mipgen` Kaiser | 4096² RGBA, 13 levels written | 2.48 s | 1.72 s | 1.4× |
| `gfx-mipgen --filter box --coverage 0.5` | 4096² RGBA | 2.44 s | 1.70 s | 1.4× |
| `gfx-uv-check --resolution 4096` | 200k-triangle UV sphere | 0.30 s | 0.24 s | 1.2× |
| `gfx-normal-bake check` | 4096² normal map | 0.46 s | 0.40 s | 1.15× |
| `gfx-lut gen --size 129` | 2.1M entries | 1.12 s | 0.97 s | 1.15× |
| `gfx-sdf --method 8ssedt` | 4096² glyph mask | 1.36 s | 1.29 s | 1.05× (PNG load only) |
| `gfx-palette quantize --palette` (4 colours, ordered) | 4096² RGBA | 1.09 s | 1.04 s | ≈1.0× |

## What changed

### `gfx-lod` (`src/lod.rs`, `src/common.rs`)
- **Deviation measurement** took about 95% of the runtime. It compared every
  sampled source vertex against every simplified triangle (O(S·T)). Now it
  uses a median-split BVH with a nearest-first, branch-and-bound traversal. A
  node is skipped only when its box is farther than the current best by
  1e-6 × the scene scale. The minimum is order-independent, so it equals the
  brute-force minimum bit for bit.
  - Near-degenerate triangles, whose closest-point arithmetic is
    ill-conditioned, are always evaluated.
  - Triangles with two bit-identical corners stay prunable. For those,
    `point_tri_dist` provably returns a corner distance, a point on an edge,
    or NaN, which `min` ignores. This matters for UV-sphere poles.
- **Simplifier setup:** the `HashMap<(u32,u32)>` edge table became a stable sort
  of packed `u64` edge keys. It gives the same edge order and the same "first
  face".
- **Simplifier heap:** entries are 24-byte keys (cost, u, v, slot) with the same
  ordering as before. The payload lives in a reusable slot array, so the pop
  sequence is unchanged and sift moves are cheaper.
- **OBJ parsing:** no per-line `Vec` allocations, and the ASCII-whitespace
  splitter is used when a line is ASCII without U+000B.
- **OBJ writing:** `push_fixed` reproduces `{:.6}` exactly, using exact
  integer scaling with round-half-even. It is tested against `format!` on
  100k random values. This avoids the slow bignum fallback in the formatter.

### `gfx-palette` (`src/palette.rs`)
- **Median cut:**
  - PNG-decoded colours are exact 8-bit levels, so the cut runs on packed
    bytes.
  - The stable sort is a 256-bucket counting sort, which gives the same order
    as the stable `sort_by(total_cmp)`.
  - Box ranges are cached instead of recomputed for every box on every split.
  - The f32 fallback uses an LSD radix sort on the total-order key.
- **Nearest colour** (palettes of 16 or more): a lazily built 32³ cell grid.
  Each cell lists the entries that can win anywhere in the cell, computed from
  conservative min/max redmean bounds plus a 1e-4 margin. Scanning those
  entries in index order with the same strict `<` returns exactly the linear
  scan's index. Smaller palettes keep the plain scan, which is cheaper.

### `gfx-sprite-pack` (`src/sprite_pack.rs`)
- **MaxRects prune** went from all-pairs O(n²) to O(n·k). Free rectangles
  carried over from the previous prune never contain each other, so only the
  k freshly split rectangles need checking against everything. The resulting
  free list is identical, in the same order; a test checks this against the
  old all-pairs prune.

### `gfx-normal-bake` (`src/normal_bake.rs`)
- Wrapped neighbour indices are precomputed per row and column. The old path
  did 18 `rem_euclid` wraps plus a closure call per pixel.
- Row slices are used, and the per-pixel `acos` is memoised by the bits of the
  normal's z component (a direct-mapped cache).
- The arithmetic expression is unchanged; a test checks it against the
  original per-sample formulation.

### `gfx-mipgen` (`src/mipgen.rs`, `src/common.rs`)
- `to_linear` looks exact 8-bit levels up in a table of `srgb_to_linear`.
- `to_srgb` memoises by input bits in a direct-mapped cache. Level 0 has few
  distinct values.
- The box and Kaiser loops use row slices and precomputed clamped tap indices.
  The vertical pass accumulates a whole row per tap, keeping each texel's tap
  order.
- The coverage binary search counts over a dense alpha array.

### Shared PNG I/O (`src/common.rs`)
- `load_png` uses `into_rgba8` (no copy) and a `k/255` table.
- `save_png` converts into a pre-sized buffer.

### `gfx-lut` (`src/lut.rs`)
- `apply` precomputes per-channel lattice cell and fraction for all 256 input
  levels. `floor` is replaced by an exact truncation, since the value is
  non-negative.
- `.cube` writing uses `push_fixed`; an f32 prints like its exact f64
  widening, which is tested.

### `gfx-sdf` (`src/sdf.rs`)
- **Exact EDT column pass:** for binary masks, a column with any feature
  transforms to the exact squared distance to its nearest feature. The INF
  parabolas' intersections lie about 1e16 texels away, so the envelope never
  selects them. That is computed for all columns at once with two cache-friendly
  row sweeps. A featureless column always yields the same values, computed
  once with the original 1-D transform. Non-binary input keeps the
  per-column path.
- The row pass keeps the original Felzenszwalb–Huttenlocher code, with bounds
  checks hoisted.

### `gfx-uv-check`
- Only the faster OBJ parse. Rasterisation already bins per triangle bounding
  box.

## Skipped / reverted
- **8SSEDT row-slice rewrite: reverted.** It ran fewer instructions but was
  about 7% slower in A/B timing (more branchy). The original sweep is kept.
- **Pre-linearised LUT lattice / hoisted `2^exposure` in `gfx-lut gen`:
  reverted** (<5% gain).
- **Threads:** none added. The machine is shared, and every tool is already
  dominated by inherently sequential parts: PNG (de)compression, which must
  produce identical bytes, error diffusion, and the QEM collapse order.
- **PNG encoder settings** were not touched, because they would change output
  bytes. PNG encode/decode is now the largest share of most image tools.
