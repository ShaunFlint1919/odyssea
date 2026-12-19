# ui — benchmarks

Reproduce with `scripts/bench.sh` (A/B against older binaries with
`BASE_BIN=/path/to/old/target/bench-fast scripts/bench.sh`). Inputs are generated,
seeded, by the script:
- 30k-key en/fr/ja string tables
- a 10k-widget layout
- 20k subtitle cues
- two 3000×3000 RGBA PNGs: noise (nearly every colour unique) and a blocky "screenshot"

**Method.** `bench-fast` profile. Every case was run 5 times, with the old and new
binaries alternating run by run, on a shared 4-core machine (load average 7–10). The
table shows the median wall-clock time of each process. All outputs (JSON, PNGs, VTT) are
byte-identical to the old binaries.

| tool / case | workload | before | after | speedup |
|---|---|---:|---:|---:|
| ui-text-fit (metrics JSON) | 10k widgets × en/fr/ja | 1.81 s | 0.59 s | 3.04× |
| ui-text-fit (`--font latin.ttf`) | 10k widgets × en/fr | 1.86 s | 0.39 s | 4.75× |
| ui-contrast `simulate` | 3000×3000 noise PNG, 4 CVD types | 8.57 s | 4.99 s | 1.71× |
| ui-contrast `simulate` | 3000×3000 blocky screenshot, 4 CVD types | 0.76 s | 0.30 s | 2.53× |
| ui-glyphs `check` | 2-font chain, 3 × 30k-key tables | 0.37 s | 0.13 s | 2.87× |
| ui-loc-check *(unchanged)* | en vs fr/ja, 30k keys, limits | 0.25 s | 0.24 s | ≈1 |
| ui-pseudo-loc *(unchanged)* | 30k keys | 0.12 s | 0.12 s | ≈1 |
| ui-subtitles `--fix` *(unchanged)* | 20k cues | 0.28 s | 0.30 s | ≈1 |

## What changed

- **ui-text-fit** (`text_fit.rs`)
  - `Metrics::char_px` did a string-keyed `BTreeMap` lookup (encoding the char to UTF-8
    each time) for every character of every wrap attempt.
  - `Metrics` now builds, lazily and once, a 64k-entry advance table for the BMP. It is
    resolved exactly like the map lookup: zero-width first, then the map, then the
    wide / default fallbacks. Characters outside the BMP keep the old path.
  - The table sits in a `#[serde(skip)]` `OnceLock`.
  - A test compares it with the map lookup bit for bit.
- **ui-contrast `simulate`** (`contrast.rs`, `bin/ui-contrast.rs`)
  - The per-image colour memo is a dense 2²⁴-entry table instead of a SipHash `HashMap`.
    It is zero-initialised, so only pages for colours actually present are touched.
  - sRGB→linear uses a 256-entry table of the same `srgb_to_lin` values.
  - The arithmetic is exactly that of `simulate()`, and a test checks every pixel against
    it.
  - The CVD types are simulated and PNG-encoded in parallel on scoped std threads. The
    files are written and reported in the original order.
  - The decoded image is no longer copied (`into_rgba8`).
- **ui-glyphs** (`glyphs.rs`): `collect_chars` formatted a `"lang:key"` string for every
  character. It is now built lazily, once per string and only while a character still
  has fewer than 3 recorded locations. Same results.

## Not optimized

- **ui-loc-check, ui-pseudo-loc, ui-subtitles, ui-icu, ui-tokens, ui-bindings,
  ui-flow.** All are linear and finish in 0.1–0.3 s on 20–30k-entry inputs, dominated by
  JSON / TOML parsing and output.
