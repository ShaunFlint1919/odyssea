# gdt-vfx benchmark log (second optimization pass)

Machine: shared 4-vCPU Xeon (Sapphire Rapids, KVM), load average ~8, so
wall-clock numbers swing ±15%. Comparisons use `scripts/bench.sh 7` (median
of 7 runs) on the pre-pass binaries (saved before any change) and on the new
build: baseline, new, baseline again. Ranges in "before" are the two baseline
passes.

Behavior check: `cargo test`, `scripts/smoke.sh` and `diff -r` of `out/`
against the pre-pass run: only the printed timing lines in
`logs/noise-*.log` and `logs/particles-*.log` differ; every PNG, CSV, OBJ
and JSON file is identical. Additionally, 24 `vfx-noise-tex` runs (8 channel
specs × tiled / `--no-tile` / another seed) give byte-identical PNGs and
stats, and `vfx-overdraw --json --heatmap` is identical on storm, campfire
and magic_ring.

## Per change

| # | Change | Measured effect | Kept |
|---|---|---|---|
| 1 | Overdraw: `add_disc_deferred` + `flush`. Each row span updates two entries of a per-row `i64` difference buffer, and one prefix-sum pass per frame adds the runs into the `u16` map clamped at 65535. Spans come from the same function as `add_disc`, and weights are non-negative, so `min(total, 65535)` equals the saturating per-disc sums (unit test with saturation). | `vfx-overdraw storm_overdraw`: 388-432 → 190 ms (2.0-2.3x) | yes |
| 2 | Noise: `wrap3` computes `rem_euclid` once per axis and derives the ±1 neighbours by stepping around the period (exact; unit test against `wrap`, including `i32::MIN/MAX`). Value and Perlin noise do 2 integer divisions per sample instead of 4, Worley 2 instead of 18. | `vfx-noise-tex 512` 4 channels: 100-128 → 60 ms (1.7-2.1x); worley-only: 60-86 → 50 ms | yes |

## Totals (median of 7 runs)

| Case | before ms | after ms |
|---|---:|---:|
| `vfx-overdraw storm_overdraw` | 388.5 / 432.3 | 189.9 |
| `vfx-overdraw campfire` | 27.1 / 20.4 | 23.4 |
| `vfx-particles storm_overdraw` | 64.3 / 38.5 | 48.1 |
| `vfx-particles campfire` | 12.0 / 6.7 | 6.9 |
| `vfx-noise-tex 512 x4` | 128.1 / 100.1 | 60.3 |
| `vfx-noise-tex 512 worley:8:4` | 86.4 / 60.0 | 49.5 |

## Considered and skipped

* **Particle step loops** (fusing the velocity and position passes,
  branch-free kill): curl noise dominates the step (8 corner hashes per
  particle, already one lattice pass for all three fields and rayon for
  pools of 2048 or more), the integration loops already vectorize, and the
  swap-remove kill order defines output. No change gave a measurable gain.
* **Cheaper curl-noise hash**: any different hash changes the noise and
  therefore every particle trajectory. The hash's per-axis multiplies are
  already shared across the 8 corners by the compiler.
* **Parallel overdraw rasterization**: possible (integer sums are
  order-independent), but on this shared 4-core machine the sim and the
  per-row span solve dominate after change 1.
