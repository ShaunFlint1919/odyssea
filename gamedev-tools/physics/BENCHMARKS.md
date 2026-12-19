# Benchmarks

Reproduce with `scripts/bench.sh` (bench-fast profile; `BIN=<dir>` times other binaries on
the same generated inputs). Median wall time of 5 runs on a shared, loaded 4-core machine,
so expect ±15% noise. All outputs (logs, hashes, OBJ, JSON) are byte-identical before and
after; only the self-reported `ms` timings of `phys-broadphase` differ.

| Tool | Workload | Before | After | Speedup |
|---|---|---:|---:|---:|
| phys-broadphase | `--generate 200000 --reps 1 --brute-limit 0` (SAP + grid) | 9403 ms | 2026 ms | 4.6x |
| phys-broadphase | `--generate 20000 --reps 1` (SAP + grid + brute) | 911 ms | 330 ms | 2.8x |
| phys-sim2d | `run` 1503 bodies (circles + boxes), 300 steps | 1288 ms | 388 ms | 3.3x |
| phys-hull | torus (9k tris) `--decompose --voxels 40` | 1042 ms | 184 ms | 5.7x |
| phys-hull | ellipsoid (80k verts) `--max-verts 500` | 571 ms | 440 ms | 1.3x |
| phys-buoyancy | ellipsoid (160k tris) `--mass 2000 --samples 1000` | 1516 ms | 1156 ms | 1.3x |
| phys-ccd | `bench --trials 2000000 --max-substeps 8` | 762 ms | 278 ms | 2.7x |

What changed:

- **phys-broadphase**: SAP and brute force run on structure-of-arrays copies (SAP in sweep
  order) with a branch-free 8-wide overlap mask; SAP finds each run end by binary search.
  The grid builds a sorted (cell, box) list with contiguous per-cell coordinates instead of
  a `HashMap<_, Vec<_>>`.
- **phys-sim2d**: the all-pairs collision loop is replaced by a sweep on x over slightly
  inflated bounds (a strict superset of narrowphase hits); candidate pairs are sorted into
  the original (i, j) order, so contacts and hashes are bit-identical. Non-finite bounds fall
  back to all pairs. The solver updates contacts in place instead of copying them.
- **phys-hull**: voxelization precomputes the point-independent ray/triangle terms and
  tests each voxel column only against triangles whose y/z bounds can reach its rays
  (same arithmetic per test). Quickhull caches each face's farthest outside point instead of
  rescanning every outside set per added vertex.
- **phys-buoyancy**: one prepared mesh (bounds computed once) for every waterline and
  bisection step, with the clipper specialized per up-axis.
- **phys-ccd**: `bench` draws each trial once and checks it against every substep count in
  one pass (it used to replay the same RNG stream, sin/cos and swept test per count).

Not optimized: `phys-ballistics` (bisection over sequential RK4 integrations whose exact
floating-point trajectories are the output; ~0.5 s), and the validators (`phys-materials`,
`phys-ragdoll`, `phys-stability`, `phys-suspension`), which run in a few milliseconds on
realistic configs.
