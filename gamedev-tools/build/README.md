# gdt-build: build, release, platform and patching tools

Ten genre-agnostic command-line tools for the shipping side of game development.
They live in one Cargo workspace (`gdt-build`: a library plus 10 binaries). Every binary starts with `ship-`.

All tools share these conventions:

- `--help` on every tool and subcommand, and `--json` for machine-readable reports.
- Exit codes: **0** ok, **1** a validation or check failed, **2** a usage, I/O or parse error.
- Artifacts (DOT graphs, patches, migrated saves, reports, changelogs) are written atomically: the tool writes a temp file, syncs it, then renames it.
- No git access. `ship-changelog` reads a commit log exported to a text file.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `ship-deps` | Builds the asset dependency graph by scanning JSON/TOML keys and text prefix patterns (`res://`, `#include`). Reports missing references, dead assets that the roots can't reach, and cycles (Tarjan SCC). Writes a DOT graph. | A reference is missing, there is a cycle, or a dead asset exists and `--fail-on-dead` is set |
| `ship-cachekey` | Computes a deterministic build-cache key from content hashes of the inputs (normalized paths, optional CRLF→LF), tool versions and canonical settings. `explain` diffs two key records. | `--expect` doesn't match, or `explain` finds that the keys differ |
| `ship-cert` | Checks a game config (JSON/TOML) against a certification checklist written in TOML. Rules cover required fields, icon sizes (read from PNG headers), numeric limits, enums, localized system strings, suspend/resume flags, length limits and quota sums. | Any rule with `error` severity fails; with `--strict`, warnings fail too |
| `ship-save-migrate` | Applies chained, versioned save migrations declared in TOML (rename, move, default, set, delete, transform: scale/offset/map/clamp/to_int…). Shows a leaf-path diff when run with `--dry-run`, then validates against the target schema. | There is no migration path, or the migrated save breaks the schema (types, ranges, allowed values, forbidden fields). An invalid save is never written |
| `ship-symbolize` | Resolves crash-log addresses with a linker map: binary search over sorted ranges, with ASLR rebasing from `load_base`. Groups crashes into buckets by their top frames, skipping `abort` and crash-handler frames. | More than `--max-unresolved` % of frames don't resolve (a stale map). A map with overlapping ranges exits 2 |
| `ship-patch` | Makes and applies binary delta patches. Matches blocks with a rolling Rabin–Karp hash, extends matches both ways, writes COPY/INSERT ops as LEB128 and deflates them. Lengths and hashes of both files are stored in the patch. Reports the patch size against a full download. | `apply` gets the wrong source file, or the output fails verification |
| `ship-size-trend` | Keeps a JSON-lines history of build sizes (total and per component). Compares the latest build to the rolling median, detects step changes, and renders a sparkline and a Markdown report. | The latest build (total or a component) exceeds the median by more than `--threshold` %, or goes over `--budget` |
| `ship-changelog` | Parses conventional commits from a log text file (headers, `!`, `BREAKING CHANGE`, `Player-Note`, `Tags` footers). Suggests the next semver version and renders a grouped Markdown changelog, or player-facing patch notes with `--player`. | With `--strict`, a non-merge commit doesn't follow the conventional format |
| `ship-mod-check` | Validates mod packages: the `mod.toml` schema, the semver and game-version range, path traversal, absolute or hidden paths, and forbidden file types. Resolves the whole mod set for missing deps, version mismatches, conflicts and cycles, then prints a load order (Kahn topological sort). | Any error is found |
| `ship-store-meta` | Validates store metadata per store: title/description length limits in characters, required locales, placeholder text, and icon sizes read from PNG headers. Checks achievements for unique ids and valid charset, hidden-achievement placeholder text that doesn't reveal the real description, icon size, required points and the total points cap. | Any error is found (placeholder text is only a warning) |

## Build and test

```sh
cd gamedev-tools/build
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh        # runs every tool on pass/fail fixtures; outputs go to out/
```

The binary fixtures (PNG headers and patch test packs) come from
`scripts/gen-binary-fixtures.py`, which is deterministic.

## Example commands

Run these from `build/`. `B=../target/debug` assumes the shared target dir.

```sh
B=../target/debug F=fixtures

# Asset graph: missing refs, dead assets, cycles + DOT
$B/ship-deps $F/project -c $F/deps/deps.toml --dot out/deps.dot
$B/ship-deps $F/project_broken -c $F/deps/deps.toml            # exit 1

# Cache keys and why they changed
$B/ship-cachekey key $F/cache/textures.toml -o out/a.json
$B/ship-cachekey key $F/cache/textures.toml --set quality=75 -o out/b.json
$B/ship-cachekey explain out/a.json out/b.json                  # exit 1, lists setting:quality

# Certification checklist
$B/ship-cert $F/cert/game_ok.json -r $F/cert/rules.toml
$B/ship-cert $F/cert/game_bad.toml -r $F/cert/rules.toml --json # exit 1

# Save migration v1 -> v3
$B/ship-save-migrate $F/saves/save_v1.json -r $F/saves/migrations.toml --dry-run
$B/ship-save-migrate $F/saves/save_v1.json -r $F/saves/migrations.toml -o out/save_v3.json

# Crash symbolization and bucketing
$B/ship-symbolize $F/crash/crashes.log -m $F/crash/game.map -o out/crashes.sym.txt

# Binary patching
$B/ship-patch make $F/patch/old.pak $F/patch/new.pak -o out/update.gdtp
$B/ship-patch apply $F/patch/old.pak out/update.gdtp -o out/new.pak
$B/ship-patch info out/update.gdtp

# Build-size trend
$B/ship-size-trend --history out/h.jsonl add --build b1 --component code=2000000 --component audio=5000000
$B/ship-size-trend --history $F/sizes/history_regress.jsonl check --md out/size.md   # exit 1

# Changelog and player patch notes
$B/ship-changelog $F/changelog/commits.log --current 1.4.2 --all -o out/CHANGELOG.md
$B/ship-changelog $F/changelog/commits.log --current 1.4.2 --player -o out/PATCH_NOTES.md

# Mods
$B/ship-mod-check $F/mods/good --game-version 1.5.0
$B/ship-mod-check $F/mods/good $F/mods/bad --game-version 1.5.0   # exit 1

# Store metadata and achievements
$B/ship-store-meta $F/store/meta_ok.json -r $F/store/rules.toml
$B/ship-store-meta $F/store/meta_bad.json -r $F/store/rules.toml --store console-store  # exit 1
```

## Layout

```
build/
  Cargo.toml            workspace + package gdt-build
  src/lib.rs            module index
  src/common.rs         errors, FNV-1a hashing, atomic writes, globbing, JSON paths, semver, PNG
  src/<tool>.rs         core logic + unit tests for each tool
  src/bin/ship-*.rs     clap front-ends
  fixtures/             mini project trees, configs, saves, maps, logs, mods, store data
  scripts/smoke.sh      end-to-end exit-code checks
```

## Known limits

- Reference patterns are literal prefixes. There are no regular expressions, because the build stays free of extra dependencies.
- The linker map uses a simple `addr size symbol [object]` text format. MSVC/GNU map files have to be converted to it first.
- Patches hold the whole old file in memory, so they suit packs up to a few hundred MB.
