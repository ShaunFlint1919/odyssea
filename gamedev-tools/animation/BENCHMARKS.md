# gdt-animation benchmarks

All numbers are wall-clock medians of 5 back-to-back runs. They were taken with
`scripts/bench.sh 5` using the `bench-fast` profile (thin LTO), with the
baseline binaries and the optimized binaries run one after the other. The
4-core machine was shared (load average about 5), so sub-0.2 s numbers are
noisy. Small differences were re-checked with alternating A/B user+sys
timings.

**Outputs are byte-identical.** Every BVH, JSON and stdout file of every
workload below was compared with `diff -r` against the baseline build (stdout
only had the output directory masked). The smoke script's `out/` matches the
pre-optimization `out/` byte for byte. No floating-point operation was
reordered.
- Caches return the value computed for bit-identical inputs.
- Search pruning only skips work that provably cannot win or tie, with
  margins far above rounding error.
- Unit tests compare each fast path against a copy of the original code: RDP
  on periodic, noisy, tied and offset series; blend-space sampling on random,
  lattice and sliver layouts; FK; the tokenizer; and the cone limit.

Reproduce: `scripts/bench.sh [RUNS] [WORK_DIR] [BIN_DIR] [OUT_DIR]`. The inputs
are made on first use with `anim-bvh synth`: a 60 000-frame walk with noise
and a 30 000-frame sliding walk. A small Python script adds a 2004-sample 2D
blend space and an IK file with 6 chains of 4–14 joints.

| tool / workload | before | after | speedup |
|---|---:|---:|---:|
| `anim-compress compress --max-error 0.02 --bits 8` (3 iterations), 60k frames | 6.88 s | 0.66 s | **10.4×** |
| `anim-blendspace --resolution 200 --grid-out`, 2004 samples | 2.01 s | 0.25 s | **8.1×** |
| `anim-compress compress --max-error 0.5`, 60k frames | 2.28 s | 0.36 s | **6.4×** |
| `anim-bvh synth --frames 60000` | 0.43 s | 0.17 s | **2.5×** |
| `anim-compress decompress` → BVH, 60k frames | 0.46 s | 0.20 s | **2.3×** |
| `anim-root-motion --curve-out --in-place-out`, 30k frames | 0.28 s | 0.20 s | 1.4× |
| `anim-bvh info --ranges` (BVH parse), 60k frames | 0.090 s | 0.083 s | 1.08× (A/B user+sys) |
| `anim-ik bench` 6 chains × 2 solvers × 4000 targets | 3.48 s | 3.28 s | 1.06× (A/B user+sys) |
| `anim-ik bench` fixture × 20000 targets | 2.39 s | 2.30 s | 1.04× (A/B user+sys) |
| `anim-bvh validate` / `convert` (JSON) | ≈0.1–0.2 s | unchanged | – |

## What changed

### Keyframe compression (`src/compress.rs`, `src/bvh.rs`)
- **RDP farthest-point search was quadratic on periodic curves.** Each split
  peels one gait cycle off a 60k-frame segment, about 2.4·10⁸ samples scanned
  per leg channel.
  - Each channel now gets a segment tree of upper/lower convex hulls of
    `(frame, value)`. The chord error is affine in `(i, v)`, so its maximum
    over a node is attained at a hull vertex, which gives a tight per-node
    bound.
  - A best-first branch-and-bound finds the largest error and, on ties, the
    lowest index. That is exactly the point the original strict-`>` scan
    returns.
  - Nodes are skipped only when bound + 1e-7·|max value| is below the best,
    or ties it at a later index. Leaves are scanned with the original
    arithmetic.
  - Short or non-finite series use the plain scan.
- **Sorted key list:** RDP keys are distinct, so they are collected from a
  presence map instead of `sort_unstable` when dense.
- **Work hoisted out of the error-bound loop:** each channel's series, min/max
  and hull tree are built once per clip instead of once per iteration, and the
  source clip's world positions are computed once.
- **FK** (`Clip::fk_cached`, also used by `world_positions`) reuses a channel's
  rotation quaternion when its value is bit-identical to the previous frame.
  Constant channels are common, so many `sin_cos` calls are skipped.
- **BVH writing** (`write_bvh`): `push_fixed` reproduces `{:.4}` exactly,
  using exact integer scaling with round-half-even. It is tested against
  `format!` on 100k random values. It avoids the formatter's slow bignum
  fallback and the per-value `String`s. This is where most of the `synth`,
  `decompress` and `root-motion` gains come from.
- **BVH parsing:** text that is pure ASCII without U+000B is tokenised with
  `split_ascii_whitespace` (same tokens). Error messages are unchanged.

### Blend spaces (`src/blendspace.rs`, `src/bin/anim-blendspace.rs`)
- **Bowyer–Watson** keeps each triangle's circumcircle alongside it, mirrored
  through the same `push`/`swap_remove` sequence. Circumcircles are no longer
  recomputed for every inserted point, and the triangle order is unchanged.
- **Point location:** a uniform grid of triangle buckets, built from bounding
  boxes padded by 1e-4 of the longest edge. Ill-conditioned triangles go to a
  list checked for every query. Candidates are tried in ascending triangle
  index, so the first containing triangle is the same as in the full scan.
- **Outside-hull clamp:** triangles whose bounding box is provably farther
  than an upper bound (from the nearest box) are skipped. The rest are
  scanned in the original order with the original strict `<`.
- **Lint reuse:** `lint_prepared` hands its prepared space and weight grid to
  the binary, which previously rebuilt both for `--grid-out`.

### IK (`src/ik.rs`)
- Cone limits are resolved once per solve. `clamp_cone` skips the `acos` when
  the cosine is at least `cos(max) + 1e-9`; the acos would then be at least
  ~1e-9 rad below the limit, so the outcome is the same. A test sweeps values
  around the boundary.
- The solvers are tight sequential floating-point loops. Making them faster
  would require reordering their arithmetic, so the gain stays small.

## Skipped
- **IK parallelism** (std threads over bench samples): skipped. The machine is
  shared, and the solver maths is unchanged.
- **"Unchanged ancestor" FK reuse:** not done. In these clips the root moves
  every frame, so every world transform changes. Per-channel rotation reuse
  captures the constant-channel savings instead.
- **JSON (de)serialisation** in `convert` / `validate-json` is serde-bound and
  was left alone.
