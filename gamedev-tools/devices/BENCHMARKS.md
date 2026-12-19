# devices benchmarks

Measured on the shared 4-core machine (load average ~5-8 from other builds)
with the `bench-fast` profile (thin LTO), median of 5 back-to-back runs;
before/after pairs were run back to back. Reproduce with `scripts/bench.sh`
(it generates the same workloads with the tools' own seeded `gen`
subcommands).

Outputs are byte-identical to the pre-optimization build for the same inputs
and seeds: every `scripts/smoke.sh` output and every workload output below
(including gyro tune for both filter families, the filtered gyro CSV and the
tuned gesture thresholds TOML).

| Tool | Workload | Before | After | Speedup | What changed |
|---|---|---:|---:|---:|---|
| dev-touch-gestures tune | 400 gestures per class, 432-point threshold grid | 0.444 s | 0.047 s | 9.4x | `classify` split into `features` (the event scan, which uses no thresholds) and `decide`; the grid search extracts features once per gesture and only re-runs the cheap decision per grid point. Plus the faster CSV reader |
| dev-touch-gestures eval | same stream | 0.080 s | 0.035 s | 2.3x | CSV reader |
| dev-gyro tune | 120 s at 500 Hz (60k samples), 36 one-euro filters x 5 tighten levels | 0.656 s | 0.256 s | 2.6x | per-trace values (raw input speed, settled-hold mask) computed once instead of per candidate; constant filter alphas computed once per run; the 5 tighten variants of a filter run in one interleaved pass (independent filter chains, identical arithmetic); all cross-correlation lags accumulated in one pass with one accumulator per lag, each still summed in sample order (and the two neighbour lags are reused, not recomputed) |
| dev-deadzone analyze | 400k stick samples (12.6 MB CSV) | 0.258 s | 0.131 s | 2.0x | CSV reader |
| dev-deadzone compare | same | 0.359 s | 0.179 s | 2.0x | CSV reader |
| dev-vr-comfort analyze | 3000 s at 90 Hz, harsh style (16 MB CSV) | 0.352 s | 0.192 s | 1.8x | CSV reader |
| dev-input-latency analyze | 500k log rows (16.6 MB CSV) | 0.220 s | 0.127 s | 1.7x | CSV reader; `stats::sorted` uses `sort_unstable_by(total_cmp)` (values equal under `total_cmp` have identical bits, so the result is the same) |
| dev-input-latency model | 1M samples per model | 0.203 s | 0.191 s | ~1.06x | the sort change only; within noise |

CSV reader (`io::Table`): fields are stored as byte ranges into one owned
copy of the file instead of one `String` per field (and `load` no longer
copies the text). Comments, blank lines, trimming, ragged-row errors and
parse error messages are unchanged. `Table::rows` became `Table::len()`.

New test: `fast_paths_match_reference_bit_for_bit` compares every candidate
of `tune` (both families, including a 5-sample trace and an unbounded lag
window) and `evaluate` with acceleration gain against the original
per-sample / per-lag code kept in the test.

## Not changed

- **rayon**: not a dependency of this workspace, so no new parallelism.
- **dev-input-latency model**: the Monte Carlo loop is a single seeded RNG
  stream whose order must be kept; per-sample work is a few divisions.
- **dev-haptics, dev-mobile-thermal, dev-safe-area, dev-remap,
  dev-xr-guardian**: small TOML inputs, done in milliseconds.
