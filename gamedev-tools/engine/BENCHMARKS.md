# gdt-engine benchmark log (second optimization pass)

Machine: shared 4-vCPU Xeon (Sapphire Rapids, KVM), load average ~8, so
numbers swing ±15%. Current numbers: `scripts/bench.sh 5` (see the README
table). The second pass made **no code changes** in this workspace: the
one candidate that was implemented and verified did not clear the 5% bar.

## Attempts

| # | Change | Result | Kept |
|---|---|---|---|
| 1 | BVH build with one pass fewer per level: compute the children's centroid bounds inside the partition pass and pass them down, instead of re-folding every node's items in `best_split`. Min/max only, so the tree is identical. Verified with a digest of every node's bounds bits, the leaf order and the ids (4 scenes up to 50k boxes): identical to the original build. | Interleaved, 7 runs on `eng-spatial --n 50000`: first 518 → 490 ns/op (5.5%), then 480 → 470 (2%). In-process timing harness, 3 runs: 502/495/510 vs 493/499/501 (≈1%). | no (< 5%) |
| 2 | (experiment) Binning with 4 interleaved accumulator sets, merged after the pass, to break read-modify-write chains on hot bins. Tree identical (digest). | No measurable change (574/563/573 vs 565/576/581 ns/op). | no |
| 3 | (experiment, not order-preserving) Branchless out-of-place partition, to measure what the partition branch costs. | Slower (514-534 vs ~500 ns/op), so the branch is not the bottleneck. Never applied: it changes leaf order and so the order of BVH query results. | no |

Instrumenting the build (50k boxes) shows ~296 ns/object in `best_split`
(binning both axes) and ~202 ns/object in partitioning, spread over ~15
levels. Neither store-forwarding chains (#2) nor branch mispredictions (#3)
dominate.

## Looked at and left alone

* **SPSC ring**: already publishes the tail once every 32 pushes and the head
  once per drained batch. Its 2-thread numbers mostly reflect scheduling on
  this oversubscribed machine (7-10 ns/op, ±30% run to run), so no gain could
  be measured.
* **ECS churn and alloc churn** (12-24 ns/op): random entity and handle
  access over 100k entities, so the cost is cache misses, not instruction
  count.
* **Q16.16 transform**: needs 64-bit products. Baseline x86-64 has no packed
  64-bit multiply, and enabling target features would change the build for
  every tool.
* **Math, intern, serialize**: already at a few ns per op or allocation-bound
  baselines whose point is to allocate.
