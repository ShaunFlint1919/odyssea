# Benchmarks: hot-path optimizations

* **Build:** `cargo build --profile bench-fast` (release settings with thin LTO).
* **Machine:** a shared 4-core VM with a load average of about 5–8 from other jobs. Each
  figure is the best of 3 runs, and each tool also keeps the best of its own repeated
  timings.
* **Chunks:** `lvx-vox-gen --seed 7`, one chunk of 32×64×32 (65,536 voxels) and one of
  64×128×64 (`--size 64 --height 128`, 524,288 voxels).

"Before" is the `--reference` implementation, which is the first version of each
algorithm. "After" is the default optimized path. Both paths stay in the code:

* Unit tests assert that they produce identical results. `vox_mesh` compares quad lists on
  random chunks. `vox_light` compares the light field after each of 300 random edits.
  `vox_raycast` compares hits on 2,000 random rays.
* `scripts/smoke.sh` compares the fast and reference OBJ files and the light and raycast
  JSON reports byte for byte.

| Hot path | Chunk | Before | After | Speedup |
|---|---|---:|---:|---:|
| Greedy mesh + AO (`lvx-vox-mesh --bench 30`) | 32×64×32 | 5.73 ms | 1.09 ms | **5.3×** |
| Greedy mesh + AO | 64×128×64 | 45.1 ms | 7.30 ms | **6.2×** |
| Lighting full recompute (`lvx-vox-light --timing`) | 32×64×32 | 1.56 ms | 0.367 ms | **4.3×** |
| Lighting full recompute | 64×128×64 | 13.26 ms | 3.53 ms | **3.8×** |
| Lighting incremental edit (2,000 seeded edits) | 32×64×32 | 13.9 µs/edit | 3.65 µs/edit | **3.8×** |
| Lighting incremental edit | 64×128×64 | 25.4 µs/edit | 5.60 µs/edit | **4.5×** |
| DDA raycast (`lvx-vox-raycast --rays 1000000`) | 32×64×32 | 7.87 Mrays/s | 9.32 Mrays/s | **1.18×** |
| DDA raycast | 64×128×64 | 3.79 Mrays/s | 4.50 Mrays/s | **1.19×** |

Incremental lighting compared with a full recompute: one edit costs about 1/100 of a
recompute on the small chunk and about 1/600 on the large one.

## What changed

### Meshing (`vox_mesh::mesh`)

* Copies the chunk once into a padded volume with one layer of air on every side, plus an
  opacity byte array. Every neighbour and AO lookup becomes an indexed load at a fixed
  stride, with no 3D bounds checks.
* Computes each face's AO from 8 shared loads (4 edges, 4 corners) instead of 12
  bounds-checked lookups.
* Allocates the slice mask once per axis and skips greedy merging for slices with no
  visible faces.
* Keeps the same mask keys, greedy order and quad emission, so the OBJ output is
  byte-identical.

### Lighting (`vox_light::FastLighting`)

* Uses a padded volume with an opaque border. A neighbour is `i + offset[d]`, with no
  `div`/`mod` coordinate decoding and no bounds checks.
* Selects the channel (sun or block light) with a const generic, so the sky-column rule
  compiles out of the block-light loop.
* Replaces `VecDeque` with reusable `Vec<u32>` FIFO queues and a head cursor. The removal
  and re-propagation phases run the same operations in the same order as the reference.
* Fills sky columns directly during a full recompute. It then queues only the sky voxels
  that can still brighten a neighbour, which shortens the queue a lot and reaches the same
  fixpoint.

### Raycasting (`vox_raycast::raycast`)

* Walks a linear voxel index using a precomputed signed stride per axis.
* Replaces 3D bounds checks with per-axis "steps left before leaving the chunk"
  counters.
* Picks the step axis without branches but with the same tie-breaking, and checks
  pickability with a table lookup. Voxel coordinates are decoded only when there is a hit.
* Keeps the floating-point operations identical, including the order of the `t_max`
  accumulation, so the hit voxel, face normal and `t` are bit-identical.
* The gain is modest because each step is bound by the floating-point compare chain and
  random memory access. Removing that limit would mean empty-space skipping (for example a
  coarse occupancy mip), which changes how `t` accumulates.

## Other measurements (not optimized further)

* `lvx-vox-gen`, 2×2 chunks of 32×64×32: about 40 ms in a debug build, parallel per chunk.
* `lvx-vox-compress` on a 32×64×32 terrain chunk:

| Codec | Size | Ratio |
|---|---:|---:|
| `rle+deflate` | about 2.1 KB | 31× |
| `deflate` | about 2.2 KB | 29× |
| `rle` | about 4.8 KB | 13.5× |
| `octree` | about 13 KB | 4.7× |
| `palette` | about 32 KB (4 bits per voxel) | 2× |
