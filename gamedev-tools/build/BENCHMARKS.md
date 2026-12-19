# Benchmarks

Reproduce with `scripts/bench.sh` (bench-fast profile; `BIN=<dir>` times other binaries on
the same generated inputs). Median wall time of 5 runs on a shared, loaded 4-core machine,
so expect ±15% noise. Outputs (patch files, reports, JSON) are byte-identical before and after.

| Tool | Workload | Before | After | Speedup |
|---|---|---:|---:|---:|
| ship-patch | `make` 23 MB old → 12 MB new, 8 MB of it novel | 796 ms | 734 ms | 1.08x |
| ship-patch | `make` 23 MB, 400 scattered edits | 775 ms | 748 ms | ~1.0x (noise) |

What changed:

- **ship-patch**: the block index (`HashMap<u64, Vec<usize>>`, one lookup per byte position
  in unmatched regions) uses a small FxHash-style hasher from `common` instead of SipHash.
  The keys are already rolling hashes and the map is never iterated, so the output is unchanged.
  The "full download" size is measured by deflating into a byte counter instead of a buffer.

Why the gains are small: profiling `make` on the edit workload gives about 80 ms for the
diff, 65 ms for hashing and encoding, and about 615 ms for `deflate(new)` at
`Compression::best()`. That last step produces the reported "full download" size, so it
must keep its exact level and backend. It is inherently serial (no rayon in this crate,
and plain threads were out of scope), so it bounds the tool.

Not optimized (already efficient at scale, or dominated by work the output depends on):

- `ship-symbolize`: 20k crashes × 12 frames against 200k symbols in ~0.36 s, already a binary search.
- `ship-size-trend`: 50k history entries in ~0.33 s, almost all of it JSON parsing.
- `ship-changelog`: 60k commits in ~0.12 s.
- `ship-deps`: 6000 files in ~0.08 s.
- `ship-cachekey`: 80 MB of inputs in ~0.19 s. The byte-serial FNV-1a whose value is the key bounds it.
- `ship-cert`, `ship-store-meta`, `ship-mod-check`, `ship-save-migrate`: millisecond validators.
