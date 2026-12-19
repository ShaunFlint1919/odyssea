#!/usr/bin/env bash
# Smoke test: build, run every pcg-* tool on fixtures, assert exit codes
# (0 pass, 1 check failure, 2 usage/IO error) and seed determinism.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET="$(cargo metadata --no-deps --format-version 1 | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET/debug"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

PASS=0
# expect CODE DESCRIPTION -- command...
expect() {
  local want="$1" desc="$2"
  shift 3
  local got=0
  "$@" >"$OUT/last.log" 2>&1 || got=$?
  if [[ "$got" != "$want" ]]; then
    echo "FAIL: $desc (expected exit $want, got $got)"
    cat "$OUT/last.log"
    exit 1
  fi
  PASS=$((PASS + 1))
  echo "ok   [$want] $desc"
}
# same_output DESCRIPTION FILE_A FILE_B
same() {
  if ! cmp -s "$2" "$3"; then
    echo "FAIL: $1 ($2 and $3 differ)"
    exit 1
  fi
  PASS=$((PASS + 1))
  echo "ok   [=] $1"
}

# --- pcg-names
expect 0 "names: generate novel names" -- "$BIN/pcg-names" "$FX/names_corpus.txt" -n 25 --blocklist "$FX/names_blocklist.txt" --min-distance 0.2 --out "$OUT/names.txt"
expect 0 "names: json report" -- "$BIN/pcg-names" "$FX/names_corpus.txt" -n 10 --order 2 --json --out "$OUT/names.json"
expect 1 "names: tiny corpus cannot yield novel names" -- "$BIN/pcg-names" "$FX/names_tiny.txt" -n 5 --min-len 1
expect 2 "names: missing corpus" -- "$BIN/pcg-names" "$FX/does_not_exist.txt"
"$BIN/pcg-names" "$FX/names_corpus.txt" -n 40 --seed 9 --out "$OUT/names_a.txt"
"$BIN/pcg-names" "$FX/names_corpus.txt" -n 40 --seed 9 --out "$OUT/names_b.txt"
same "names: deterministic for a seed" "$OUT/names_a.txt" "$OUT/names_b.txt"

# --- pcg-grammar
expect 0 "grammar: check valid grammar" -- "$BIN/pcg-grammar" check "$FX/tavern_grammar.json"
expect 1 "grammar: check broken grammar" -- "$BIN/pcg-grammar" check "$FX/broken_grammar.json" --json
expect 0 "grammar: generate samples" -- "$BIN/pcg-grammar" gen "$FX/tavern_grammar.json" -n 50 --json --out "$OUT/rumours.jsonl"
expect 1 "grammar: gen refuses broken grammar" -- "$BIN/pcg-grammar" gen "$FX/broken_grammar.json"
expect 1 "grammar: impossible uniqueness" -- "$BIN/pcg-grammar" gen "$FX/tavern_grammar.json" -n 5000 --unique --retries 20

# --- pcg-sprites
expect 0 "sprites: creature sheet" -- "$BIN/pcg-sprites" --template creature --out "$OUT/creatures.png" --json
expect 0 "sprites: random ships with palette" -- "$BIN/pcg-sprites" --template random --palette "#d04648,#597dce,#6daa2c,#dad45e" --out "$OUT/random.png"
expect 0 "sprites: custom template" -- "$BIN/pcg-sprites" --template-file "$FX/ship_template.txt" --out "$OUT/custom_ships.png"
expect 0 "sprites: single sprite for puzzle input" -- "$BIN/pcg-sprites" --template robot -n 1 --scale 1 --pad 0 --out "$OUT/one_sprite.png"
expect 1 "sprites: empty template cannot meet min fill" -- "$BIN/pcg-sprites" --template-file "$FX/empty_template.txt" --out "$OUT/never.png"
expect 2 "sprites: unknown template" -- "$BIN/pcg-sprites" --template blimp

# --- pcg-items
expect 0 "items: check database" -- "$BIN/pcg-items" check "$FX/items.toml"
expect 1 "items: check broken database" -- "$BIN/pcg-items" check "$FX/items_broken.toml"
expect 0 "items: generate loot" -- "$BIN/pcg-items" gen "$FX/items.toml" -n 40 --json --out "$OUT/items.json"
expect 0 "items: distribution report (strict)" -- "$BIN/pcg-items" gen "$FX/items.toml" -n 5000 --report --strict

# --- pcg-quests
expect 0 "quests: check templates" -- "$BIN/pcg-quests" check --world "$FX/world.json" --templates "$FX/quest_templates.json"
expect 0 "quests: generate" -- "$BIN/pcg-quests" gen --world "$FX/world.json" --templates "$FX/quest_templates.json" -n 8 --json --out "$OUT/quests.json"
expect 0 "quests: generated quests validate" -- "$BIN/pcg-quests" check --world "$FX/world.json" --quests "$OUT/quests.json"
expect 1 "quests: broken quests" -- "$BIN/pcg-quests" check --world "$FX/world.json" --quests "$FX/quests_broken.json"
expect 1 "quests: broken templates" -- "$BIN/pcg-quests" check --world "$FX/world.json" --templates "$FX/templates_broken.json"
expect 1 "quests: more distinct targets than world allows" -- "$BIN/pcg-quests" gen --world "$FX/world.json" --templates "$FX/quest_templates.json" -n 40 --distinct-targets

# --- pcg-music
expect 0 "music: generate midi+wav" -- "$BIN/pcg-music" gen --key D --scale dorian --bars 16 --tempo 132 --mid "$OUT/song.mid" --wav "$OUT/song.wav" --json
expect 0 "music: check generated midi" -- "$BIN/pcg-music" check "$OUT/song.mid"
expect 1 "music: check broken midi" -- "$BIN/pcg-music" check "$FX/broken.mid"
expect 2 "music: bad scale" -- "$BIN/pcg-music" gen --scale lydian-ish
"$BIN/pcg-music" gen --seed 5 --mid "$OUT/song_a.mid" >/dev/null
"$BIN/pcg-music" gen --seed 5 --mid "$OUT/song_b.mid" >/dev/null
same "music: deterministic midi" "$OUT/song_a.mid" "$OUT/song_b.mid"

# --- pcg-npc
expect 0 "npc: generate town" -- "$BIN/pcg-npc" gen "$FX/town.toml" --json --out "$OUT/npcs.json"
expect 0 "npc: generated schedules pass checker" -- "$BIN/pcg-npc" check "$FX/town.toml" "$OUT/npcs.json"
expect 1 "npc: broken schedules" -- "$BIN/pcg-npc" check "$FX/town.toml" "$FX/schedule_broken.json"
expect 1 "npc: overbooked workplace" -- "$BIN/pcg-npc" gen "$FX/town_overbooked.toml"

# --- pcg-puzzle-gen
expect 0 "puzzle: random nonogram" -- "$BIN/pcg-puzzle-gen" gen --width 15 --height 15 --json --out "$OUT/puzzle.json" --png "$OUT/puzzle.png"
expect 0 "puzzle: generated clues are unique" -- "$BIN/pcg-puzzle-gen" solve "$OUT/puzzle.json"
expect 0 "puzzle: text silhouette" -- "$BIN/pcg-puzzle-gen" gen --from-text "$FX/lantern.txt" --no-repair
expect 0 "puzzle: png silhouette (repaired)" -- "$BIN/pcg-puzzle-gen" gen --from-png "$OUT/one_sprite.png"
expect 1 "puzzle: ambiguous clues" -- "$BIN/pcg-puzzle-gen" solve "$FX/ambiguous_clues.json"

# --- pcg-lsystem
for p in koch dragon sierpinski plant bush tree3d; do
  expect 0 "lsystem: preset $p" -- "$BIN/pcg-lsystem" --preset "$p" --svg "$OUT/$p.svg" --obj "$OUT/$p.obj"
done
expect 0 "lsystem: fern file" -- "$BIN/pcg-lsystem" --file "$FX/fern.toml" --svg "$OUT/fern.svg" --json
expect 1 "lsystem: broken definition" -- "$BIN/pcg-lsystem" --file "$FX/broken_lsystem.toml"
expect 1 "lsystem: expansion limit" -- "$BIN/pcg-lsystem" --preset dragon --iterations 40 --max-len 100000

# --- pcg-palette
expect 0 "palette: generate" -- "$BIN/pcg-palette" gen --scheme triadic -n 4 --png "$OUT/palettes.png" --gpl "$OUT/palettes.gpl"
expect 1 "palette: impossible distinctness" -- "$BIN/pcg-palette" gen --min-delta-e 0.5 --attempts 10
"$BIN/pcg-palette" gen --scheme mono -n 1 --ramp 6 --json | grep -o '#[0-9a-f]\{6\}' > "$OUT/mono.hex"
expect 0 "palette: check generated ramp" -- "$BIN/pcg-palette" check "$OUT/mono.hex"
printf '#808080 #818181 #7f7f7f\n' > "$OUT/greys.hex"
expect 1 "palette: near-identical greys fail" -- "$BIN/pcg-palette" check "$OUT/greys.hex"

# --- pcg-conlang
expect 0 "conlang: seeded language" -- "$BIN/pcg-conlang" -n 12 --json --out "$OUT/conlang.json"
expect 0 "conlang: custom phonology" -- "$BIN/pcg-conlang" --phonology "$FX/conlang_elvish.toml" -n 10
expect 1 "conlang: inventory too small" -- "$BIN/pcg-conlang" --phonology "$FX/conlang_tiny.toml"

# --- pcg-variety
expect 0 "variety: diverse records" -- "$BIN/pcg-variety" "$FX/variety_ok.jsonl" --field name
expect 1 "variety: mode collapse" -- "$BIN/pcg-variety" "$FX/variety_collapsed.jsonl" --field name --json
expect 0 "variety: names via --exec" -- "$BIN/pcg-variety" --exec "$BIN/pcg-names $FX/names_corpus.txt -n 200 --seed 4"
expect 0 "variety: grammar output" -- "$BIN/pcg-variety" "$OUT/rumours.jsonl" --field text --min-unique 0.7
expect 0 "variety: item names in json doc" -- "$BIN/pcg-variety" "$OUT/items.json" --format json --pointer /items --field name --min-unique 0.2 --min-entropy 0.5 --max-mode 0.5 --max-near-dup 0.9 --min-distance 0.1
expect 2 "variety: missing input" -- "$BIN/pcg-variety"

echo "$PASS checks passed"
