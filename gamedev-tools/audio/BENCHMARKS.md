# audio — benchmarks

Reproduce with `scripts/bench.sh` (A/B against older binaries with
`BASE_BIN=/path/to/old/target/bench-fast scripts/bench.sh`). Inputs are generated,
seeded, by the script with Python's standard library only:
- a 3-minute 44.1 kHz stereo "music" WAV
- a 30 s mono drone
- a 45 s stereo padded "voice" file
- a 12-sound bank manifest

**Method.** `bench-fast` profile. Every case was run 5 times, with the old and new
binaries alternating run by run, on a shared 4-core machine (load average 7–10 from other
builds). The table shows the median wall-clock time of each process. All outputs (WAVs,
banks, JSON, stdout) are byte-identical to the old binaries.

| tool / case | workload | before | after | speedup |
|---|---|---:|---:|---:|
| aud-loudness `measure` | 3 min stereo + 45 s stereo | 0.76 s | 0.39 s | 1.94× |
| aud-loudness `normalize` | 3 min stereo to −14 LUFS | 0.73 s | 0.44 s | 1.65× |
| aud-loop-finder | 30 s drone, 1500 candidates, top 5, writes loop WAV + JSON | 1.31 s | 0.75 s | 1.73× |
| aud-tempo | 3 min stereo, beat grid JSON | 0.48 s | 0.45 s | 1.06× |
| aud-bank `pack` | 12 sounds, 204 MB raw PCM, deflate `best` | 8.28 s | 5.49 s | 1.50× |
| aud-bank `verify` | the 188 MB bank above | 0.34 s | 0.29 s | 1.20× |
| aud-bank `extract` | the 188 MB bank above, 12 WAVs | 1.07 s | 0.75 s | 1.42× |
| aud-trim *(unchanged)* | 45 s stereo | 0.06 s | 0.07 s | ≈1 |
| aud-adpcm `roundtrip` *(unchanged)* | 3 min stereo + drone | 0.58 s | 0.59 s | ≈1 |
| aud-sfx-synth *(unchanged)* | explosion × 600 | 0.15 s | 0.15 s | ≈1 |

## What changed

- **True peak** (`loudness.rs`)
  - Each channel is copied into a zero-padded contiguous buffer.
  - Eight consecutive interpolator outputs are computed side by side, so the code
    vectorises and no longer has a per-tap `% 12` ring index.
  - Every output is still a tap-ordered f32 sum. The running max of `|acc|` does not
    depend on order, so the result is bit-identical. A test compares it with the old
    ring-buffer loop.
- **K-weighting** (`loudness.rs`): the loop walks 100 ms sub-blocks directly instead of
  dividing per sample. The accumulation order is unchanged.
- **Loop finder** (`loop_finder.rs`)
  - Candidates sharing a start (and the same window lengths) are scored 4 at a time.
  - Every accumulator is still the same left-to-right f64 sum, so the results are
    bit-identical. The 9 independent add chains overlap instead of each waiting on the
    floating-point add latency. The shared `x·x` chain is computed once.
  - The signal is converted to f64 once.
  - Tests check the batch against `score_pair`, and the whole search against a naive
    scalar search.
- **Bank** (`bank.rs`, `bin/aud-bank.rs`, `common::par_map`)
  - Per-sound PCM encoding + CRC + deflate (`pack`), inflate + CRC (`verify`) and
    decode + WAV encoding (`extract`) run on scoped std threads with an order-preserving
    `par_map`. No new dependency.
  - Bytes are assembled, files written and messages printed in the original order.
    Errors surface at the same entry as before.
  - `pack` also drops a full copy of each raw buffer.
- **FFT** (`common.rs`, used by tempo)
  - Twiddles are stored contiguously per stage, so the butterfly loop walks plain slices.
  - Same values and same operations: a test checks bit-identity against the textbook
    strided loop.
  - Tempo framing copies the in-range span instead of bounds-testing every sample.
  - The overall tempo gain is small: per-bin `hypot` + `ln` dominate and were left as
    they are, since changing them would alter bits.

## Not optimized

- **aud-adpcm.** The IMA state carries across blocks, so it is serial by nature, and it
  was already tight.
- **aud-trim, aud-sfx-synth, aud-vo-check, aud-mix-graph, aud-attenuation.** Each runs
  in 20–150 ms on large inputs (a 3000-source mixer graph: 25 ms), dominated by process
  start and IO.
