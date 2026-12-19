# gdt-procgen: procedural content tools (non-terrain)

These are genre-agnostic Rust command-line tools that generate names, languages, grammars, sprites, palettes, items, quests, NPCs, music, puzzles and L-systems. A variety analyzer measures how diverse their output is. Terrain, dungeons, WFC, scatter, biomes and roads are covered by a sibling workspace.

* **Deterministic.** Every generator takes `--seed`. The same seed gives byte-identical output, which `tests/determinism.rs` and `scripts/smoke.sh` check. The PRNG is a built-in SplitMix64; there is no `rand` dependency.
* **Exit codes.** `0` means OK. `1` means a check failed: a validator found problems, or a generator could not meet its constraints. `2` means a usage or IO error.
* **Flags.** Every tool supports `--help`. Every tool that produces a report supports `--json`.

| Binary | What it does |
|---|---|
| `pcg-names` | Order-n character Markov chain with back-off, trained on a corpus. Contexts are packed into `u64`. It filters with a blocklist (exact words and substrings), rejects words already in the corpus and enforces a minimum edit distance to the corpus. |
| `pcg-grammar` | Tracery-like grammar. It supports `#sym.mod#` tags, saved variables `[var:#rule#]`, and the modifiers capitalize, capitalizeAll, upper, lower, s/plural, a and possessive. `check` finds undefined symbols, unknown modifiers, non-terminating recursion (a least-fixed-point analysis), and unreachable or recursive symbols. |
| `pcg-sprites` | Pixel-art sprites built from mirrored masks (creature, ship, robot, random or a custom template). It adds outlines, two-tone palettes and top-left lighting, then checks fill ratio and 4-connectivity, removes duplicates and writes a PNG sheet. |
| `pcg-palette` | Palettes from OKLCH harmony schemes. Ramps shift cool in the shadows and warm in the highlights. Each palette is guaranteed a minimum OKLab ΔE and WCAG contrast. Output is PNG, GIMP `.gpl` or JSON. `check` validates a hex list. |
| `pcg-items` | Affix loot. It uses weighted bases and rarities, prefix/suffix pools with tiers, level gates and exclusive groups, and flat plus `inc_` percent stats. It reports the observed against the expected rarity distribution and stat min/mean/max. `check` validates the database. |
| `pcg-quests` | Quest templates with typed slots and constraints (`alive`, `tag:`, `ne:`, `same_loc:`, `faction_ne:`, `min_danger:`…). It fills them by randomised backtracking against world facts. `check` finds nonexistent ids, self-referential givers, dead givers or targets, kill orders against the giver's own faction, and wrong target kinds. |
| `pcg-npc` | NPC trait vectors, biased by role, and 24-hour schedules. Sleep windows are moved off work shifts. Free time goes to locations by trait affinity, respecting opening hours (including ones that wrap past midnight) and capacities. `check` reports conflicts: closed venues, overcapacity, someone else's home, too little sleep and missed shifts. |
| `pcg-music` | Chiptune. It builds a Markov diatonic chord progression with a V–I cadence, AABA rhythm motifs and a chord-aware Markov melody, plus bass and drums. It writes a hand-made SMF format 0 MIDI file and a square/triangle/noise WAV. `check` parses and validates any SMF file. |
| `pcg-puzzle-gen` | Nonograms from random blobs, a PNG silhouette or a text grid. A DP line solver accepts only puzzles that line logic alone can solve, which proves the solution is unique; cells are toggled until that holds. It rates difficulty. `solve` reports one of: unique by line logic, unique only with search, multiple solutions, or no solution. |
| `pcg-lsystem` | Stochastic L-systems driven by a 3D turtle (yaw, pitch, roll, `!` shrink, branches). Six presets are built in. Output is SVG (connected runs merged into paths, coloured by depth) or OBJ line sets. It validates brackets and probabilities and caps the expansion length. |
| `pcg-conlang` | Naming languages. A seeded phonology (Zipf-weighted inventories, syllable patterns, forbidden clusters) feeds a homophone-free lexicon, affixes and glossed place, person and title names joined with sandhi. |
| `pcg-variety` | Diversity analyzer for JSONL, lines, a JSON document (`--pointer`) or a command's output (`--exec`). It measures unique ratio, Shannon entropy, mode collapse, character-bigram entropy, sampled pairwise edit distance, near-duplicates and per-field uniqueness, and fails below the thresholds. |

## Examples

```bash
cargo build
B=../target/debug   # shared target dir (see ../.cargo/config.toml)

$B/pcg-names fixtures/names_corpus.txt -n 20 --order 3 --blocklist fixtures/names_blocklist.txt --min-distance 0.25
$B/pcg-grammar check fixtures/tavern_grammar.json && $B/pcg-grammar gen fixtures/tavern_grammar.json -n 5 --seed 7
$B/pcg-sprites --template random -n 32 --cols 8 --scale 4 --out out/sprites.png
$B/pcg-palette gen --scheme split -n 3 --ramp 6 --png out/pal.png --gpl out/pal.gpl
$B/pcg-items gen fixtures/items.toml -n 10000 --min-level 1 --max-level 20 --report
$B/pcg-quests gen --world fixtures/world.json --templates fixtures/quest_templates.json -n 6 --distinct-targets
$B/pcg-quests check --world fixtures/world.json --quests fixtures/quests_broken.json      # exit 1
$B/pcg-npc gen fixtures/town.toml --seed 3
$B/pcg-music gen --key F# --scale minor --bars 16 --tempo 140 --mid out/theme.mid --wav out/theme.wav
$B/pcg-music check out/theme.mid
$B/pcg-puzzle-gen gen --width 20 --height 15 --png out/puzzle.png
$B/pcg-puzzle-gen solve fixtures/ambiguous_clues.json                                     # exit 1
$B/pcg-lsystem --preset tree3d --obj out/tree.obj --svg out/tree.svg
$B/pcg-conlang --seed 12 -n 20
$B/pcg-variety --exec "$B/pcg-names fixtures/names_corpus.txt -n 300" --min-unique 0.95
```

## Layout

* `src/lib.rs`: the shared library. It has one module per tool (`markov`, `grammar`, `sprite`, `palette`, `items`, `quests`, `npc`, `music`, `nonogram`, `lsystem`, `conlang`, `variety`) and shared helpers (`rng`, `text`, `cli`, `error`).
* `src/bin/pcg-*.rs`: thin clap front-ends.
* `fixtures/`: original corpora, grammars and configs, plus at least one failing input per checker (`broken_*`, `*_broken*`, `names_tiny.txt`, `empty_template.txt`, `town_overbooked.toml`, `ambiguous_clues.json`, `conlang_tiny.toml`, `variety_collapsed.jsonl`).
* `scripts/smoke.sh`: builds, runs every tool and asserts the exit codes for passing and failing cases and the seed determinism. It prints `N checks passed` and writes its outputs to `out/`.

## Verify

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check && scripts/smoke.sh
```
