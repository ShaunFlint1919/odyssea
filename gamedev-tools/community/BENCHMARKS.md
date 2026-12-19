# Chat filter throughput

`com-chat-filter bench`: single thread, best of 5, 200,000 seeded synthetic
chat lines (`--seed 1`, 6.2 MB, about 15 % toxic, obfuscated), release
profile (`lto = "fat"`, `codegen-units = 1`). Measured on the shared 4-core
build box while other agents were compiling (load average 6–8), so absolute
numbers are noisy. The ratio is the meaningful part.

The original pipeline is kept as `--engine naive`, so before and after can be
re-run from one binary:

```bash
B=../target/release/com-chat-filter
$B bench --config fixtures/filter.toml --n 200000 --iters 5 --engine naive
$B bench --config fixtures/filter.toml --n 200000 --iters 5 --engine fast
$B bench --config fixtures/filter.toml --n 200000 --iters 5 --engine fast --synthetic-terms 5000
```

| Config | Before (`naive`) | After (`fast`) | Speed-up |
|---|---:|---:|---:|
| fixture filter (8 terms + 3 allowlist, 47 states) | 0.69–0.87 M msgs/s (21–27 MB/s) | 3.7–4.3 M msgs/s (114–135 MB/s) | ≈ 5× |
| + 5,000 synthetic terms (23,779 states) | 0.55 M msgs/s (17 MB/s) | 3.7–4.3 M msgs/s (114–135 MB/s) | ≈ 7× |

The first measurement before any optimization (same code as `naive`) was
0.85–0.87 M msgs/s on a less-loaded box.

Intermediate steps (fixture filter):

| Step | msgs/s |
|---|---:|
| Baseline: allocating normalizer + `BTreeMap` trie with failure links | ≈ 0.85 M |
| + dense DFA (resolved transitions, byte classes, premultiplied ids, output flag bit), one-pass normalizer with an ASCII table and reused thread-local buffers, O(n) masking | ≈ 2.9 M |
| + bytes-only first pass with early-exit DFA (spans only when something matches) | ≈ 3.3 M |
| + fused first pass: normalization streams straight into the DFA with no buffer; spaced-letter merging handled by rewinding to the DFA state saved before the joining space | ≈ 4.2 M |

## Output is identical

- `scan` verdicts on a 200,800-line log (`gen --seed 7 --n 200000 --bots 20`):
  the SHA-256 of the per-message verdict JSONL is
  `345eca6b73f4ecc76a3505559cfe7c65856c0694486227b46e59cc25b8d1b0f7` both
  before the optimization and after it, and the summaries are byte-identical.
- `bench` prints an order-independent checksum of every verdict:
  `1321c0600a36a369` for both engines, with and without the synthetic terms.
- Unit tests: `DenseAc` against `NaiveAc` and brute force on random patterns;
  `FastNormalizer` (both passes) against the reference `normalize` on 3,000
  random mixed-script strings; the fused quick pass never misses a match the
  exact pass finds; both engines give equal `Verdict`s on 3,000 generated lines.
- `scripts/smoke.sh` runs `scan` with both engines and `cmp`s the verdict files.

The fast path is two-phase. The fused quick pass is *conservative*: an output
reached on a speculative path also sends the line to the exact pass. That is
why the result cannot differ from the reference, however the merging heuristic
plays out.

`--parallel` (rayon) exists, but it gave no reliable gain on this oversubscribed
machine, so no numbers are claimed for it.
