# Benchmarks

Reproduce with `scripts/bench.sh` (bench-fast profile; `BIN=<dir>` times other binaries on
the same generated inputs). Median wall time of 5 runs on a shared, loaded 4-core machine,
so expect ±15% noise. All outputs (reports, diagnostics with line numbers, JSON) are
byte-identical before and after, on the smoke fixtures and on every workload below.

| Tool | Workload | Before | After | Speedup |
|---|---|---:|---:|---:|
| story-items | 8000 items, ~23k findings | 5323 ms | 115 ms | 46x |
| story-crafting | 6000 recipes in 12 layers | 2147 ms | 79 ms | 27x |
| story-quests | 5000 quests | 1380 ms | 67 ms | 21x |
| story-combat | `combat.toml --trials 200000` | 560 ms | 362 ms | 1.5x |
| story-play | `--explore`, 605 knots, 556k states | 1469 ms | 1054 ms | 1.4x |
| story-lore | 1200 documents | 274 ms | 196 ms | 1.4x |

What changed:

- **Line lookups** (`story-items`, `story-crafting`, `story-quests`, `story-combat`): each
  diagnostic's line number came from `locate`, a scan of the whole file, and the crafting and
  combat validators ran it eagerly for every recipe or unit, so the cost was O(entities × lines).
  A `Locator` in `common` indexes the lines of a key once by the text between adjacent quotes,
  and each lookup is then a hash probe. It returns exactly what `locate` returns (values
  containing a quote fall back to the scan; a unit test compares the two).
- **story-crafting**: the raw-resource breakdown walks the cheapest-recipe DAG over integer
  ids with a per-leaf accumulator. Traversal order and arithmetic are unchanged, but there is
  no string hashing per node and no `String` allocation per leaf.
- **story-combat**: an encounter is prepared once for all trials. Turn order and the
  mitigation and hit-chance matrices are computed by the same functions, and fighter HP and
  the foe list reuse buffers, so there are no per-trial or per-action allocations and no
  string-keyed resist lookups in the loop. The RNG call sequence is identical.
- **story-play `--explore`**: the explorer steps states without formatting a transcript or
  cloning choice labels it never reads. The state and name maps use an FxHash-style hasher
  from `common`; they are never iterated.
- **story-lore**: each line is ASCII-lowercased once instead of once per glossary needle,
  and needles are case-folded once. Word hits are found lazily (callers only need the first).

Not optimized: `story-script` (compiles a 600-knot script in a few ms), `story-curves`,
`story-save` and `story-vo-coverage`. They are millisecond-scale on realistic inputs, and
vo/curves only call `locate` once per declaration.
