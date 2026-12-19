# Benchmarks

Reproduce with `scripts/bench.sh` (bench-fast profile; `BIN=<dir>` times other binaries on
the same generated inputs). Median wall time of 5 runs on a shared, loaded 4-core machine,
so expect ±15% noise. All outputs are byte-identical before and after for the same inputs
and seeds (checked on the smoke fixtures and on every workload below).

| Tool | Workload | Before | After | Speedup |
|---|---|---:|---:|---:|
| net-regions | 3000 player groups × 45 regions, k = 3 (exact search over 14,190 subsets) | 411 ms | 29 ms | 14x |
| net-clock | `--duration-s 20000`, 4 link profiles | 2659 ms | 286 ms | 9.3x |
| net-delta | 1000 entities × 3000 ticks, 7 fields | 1027 ms | 626 ms | 1.6x |
| net-relevancy | 2000 entities × 48 clients × 300 ticks, 3 strategies | 730 ms | 468 ms | 1.6x |
| net-lockstep-diff | 3 peers × 300k frames (text, JSON lines, text) | 2417 ms | 1898 ms | 1.3x |

What changed:

- **net-regions**: the exact search tests coverage with one "within target RTT" bitset per
  region, ORed per subset, instead of recomputing min-RTT and weighted RTT sums per group.
  Covered counts are still summed in group order, so the fraction is bit-identical.
- **net-clock**: the adaptive jitter buffer keeps its 128-sample window sorted
  (binary-search insert/remove) instead of copying and sorting it for every packet.
- **net-delta** (and every tool using `BitWriter`/`BitReader`): bit packing moves up to a
  byte per step instead of one bit; quantization walks entity rows without a per-value modulo.
  A unit test checks the packer against a bit-at-a-time reference.
- **net-relevancy**: positions (and grid cells) are copied once per tick into
  structure-of-arrays form and the strategy `match` is hoisted out of the entity loop.
  `select_nth_unstable_by` still sees the same candidate list, so tie handling is unchanged.
- **net-lockstep-diff**: frames whose non-ignored fields agree across all peers skip the
  per-key comparison, and JSON frames move their keys and strings instead of cloning them.
  The remaining time is parsing into the `BTreeMap` frame representation.

Not optimized: `net-fuzz-proto` (already allocation-free per packet; the cost is the
generator, mutator and the `catch_unwind` parse), `net-rollback`, `net-reliable` and
`net-lagcomp` (each well under a second at 1M frames, 300k messages and 100k shots per latency respectively), and
`net-budget` (closed-form arithmetic).
