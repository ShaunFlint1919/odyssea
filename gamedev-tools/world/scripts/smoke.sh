#!/usr/bin/env bash
# Smoke test: build, then run every world-* tool on pass and fail inputs and assert
# exit codes (0 ok, 1 check failed, 2 usage/IO/parse error) and seed determinism.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
BIN="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/debug"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0

# expect <exit-code> <description> <command...>
expect() {
  local want="$1" desc="$2"
  shift 2
  local got=0
  "$@" >"$OUT/last.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL: $desc (expected exit $want, got $got): $*"
    sed 's/^/    /' "$OUT/last.log" | head -20
  fi
}

# same <description> <file-a> <file-b>: byte-identical outputs
same() {
  if cmp -s "$2" "$3"; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL: $1 ($2 and $3 differ)"
  fi
}

# --- world-terrain ---
expect 0 "terrain generate" "$BIN/world-terrain" --width 128 --height 128 --seed 7 --out "$OUT/terrain_a.png" --preview "$OUT/terrain_preview.png"
expect 0 "terrain same seed" "$BIN/world-terrain" --width 128 --height 128 --seed 7 --out "$OUT/terrain_b.png"
same "terrain determinism" "$OUT/terrain_a.png" "$OUT/terrain_b.png"
expect 0 "terrain json" "$BIN/world-terrain" --width 64 --height 64 --seed 2 --out "$OUT/terrain_c.png" --json
expect 1 "terrain water limit" "$BIN/world-terrain" --width 64 --height 64 --seed 2 --sea-level 0.9 --max-water 0.5 --out "$OUT/terrain_d.png"
expect 2 "terrain bad args" "$BIN/world-terrain" --width 2 --height 2 --out "$OUT/terrain_e.png"

# --- world-dungeon ---
expect 0 "dungeon generate" "$BIN/world-dungeon" --seed 3 --ascii "$OUT/dungeon_a.txt" --out-json "$OUT/dungeon_a.json"
expect 0 "dungeon same seed" "$BIN/world-dungeon" --seed 3 --ascii "$OUT/dungeon_b.txt" --out-json "$OUT/dungeon_b.json"
same "dungeon determinism" "$OUT/dungeon_a.json" "$OUT/dungeon_b.json"
expect 1 "dungeon too few rooms" "$BIN/world-dungeon" --seed 3 --width 24 --height 16 --min-rooms 10
expect 2 "dungeon bad loops" "$BIN/world-dungeon" --loops 3.0

# --- world-wfc ---
expect 0 "wfc coast" "$BIN/world-wfc" "$FX/wfc_coast.toml" --width 48 --height 20 --seed 5 --ascii "$OUT/wfc_a.txt" --out-json "$OUT/wfc_a.json"
expect 0 "wfc same seed" "$BIN/world-wfc" "$FX/wfc_coast.toml" --width 48 --height 20 --seed 5 --ascii "$OUT/wfc_b.txt"
same "wfc determinism" "$OUT/wfc_a.txt" "$OUT/wfc_b.txt"
expect 1 "wfc impossible tileset" "$BIN/world-wfc" "$FX/wfc_impossible.toml" --width 8 --height 4
expect 2 "wfc unknown tile ref" "$BIN/world-wfc" "$FX/wfc_bad_ref.toml"

# --- world-scatter ---
expect 0 "scatter forest" "$BIN/world-scatter" "$FX/scatter_forest.toml" --heightmap "$FX/mask.png" --vertical-scale 12 --seed 3 -o "$OUT/scatter_a.json"
expect 0 "scatter same seed" "$BIN/world-scatter" "$FX/scatter_forest.toml" --heightmap "$FX/mask.png" --vertical-scale 12 --seed 3 -o "$OUT/scatter_b.json"
same "scatter determinism" "$OUT/scatter_a.json" "$OUT/scatter_b.json"
expect 1 "scatter overcrowded" "$BIN/world-scatter" "$FX/scatter_overcrowded.toml"
expect 2 "scatter missing file" "$BIN/world-scatter" "$FX/does_not_exist.toml"

# --- world-tilemap-lint ---
expect 0 "tilemap ok" "$BIN/world-tilemap-lint" "$FX/tilemap_ok.json"
expect 1 "tilemap broken" "$BIN/world-tilemap-lint" "$FX/tilemap_broken.json" --json
expect 2 "tilemap not json" "$BIN/world-tilemap-lint" "$FX/wfc_coast.toml"

# --- world-reach ---
expect 0 "reach ok" "$BIN/world-reach" "$FX/reach_ok.json"
expect 1 "reach softlock" "$BIN/world-reach" "$FX/reach_softlock.json"
expect 1 "reach self-locked key" "$BIN/world-reach" "$FX/reach_selflock.json" --json
expect 2 "reach bad json" "$BIN/world-reach" "$FX/spawns_fair.txt"

# --- world-chunks ---
expect 0 "chunks fixture" "$BIN/world-chunks" "$FX/chunks_ok.json"
expect 0 "chunks synthesized" "$BIN/world-chunks" "$FX/chunks_ok.json" --synthesize 5000 --seed 2 --dump-spec "$OUT/chunks_a.json"
expect 0 "chunks synthesized again" "$BIN/world-chunks" "$FX/chunks_ok.json" --synthesize 5000 --seed 2 --dump-spec "$OUT/chunks_b.json"
same "chunks determinism" "$OUT/chunks_a.json" "$OUT/chunks_b.json"
expect 1 "chunks over budget" "$BIN/world-chunks" "$FX/chunks_overbudget.json" --synthesize 3000

# --- world-spawns ---
expect 0 "spawns fair" "$BIN/world-spawns" "$FX/spawns_fair.txt"
expect 1 "spawns unfair" "$BIN/world-spawns" "$FX/spawns_unfair.txt" --json
expect 2 "spawns single team" "$BIN/world-spawns" "$FX/wfc_coast.toml"

# --- world-biomes ---
expect 0 "biomes generate" "$BIN/world-biomes" --width 160 --height 96 --scale 32 --seed 4 -o "$OUT/biomes_a.png" --legend "$OUT/biomes_a.json" --min-biomes 4
expect 0 "biomes same seed" "$BIN/world-biomes" --width 160 --height 96 --scale 32 --seed 4 -o "$OUT/biomes_b.png" --legend "$OUT/biomes_b.json"
same "biomes determinism" "$OUT/biomes_a.png" "$OUT/biomes_b.png"
expect 1 "biomes too uniform" "$BIN/world-biomes" --width 64 --height 32 --seed 4 --max-fraction 0.2
expect 2 "biomes bad size" "$BIN/world-biomes" --width 0

# --- world-roads ---
expect 0 "roads generated" "$BIN/world-roads" --seed 2 --preview "$OUT/roads_a.png" --out-json "$OUT/roads_a.json"
expect 0 "roads same seed" "$BIN/world-roads" --seed 2 --out-json "$OUT/roads_b.json"
same "roads determinism" "$OUT/roads_a.json" "$OUT/roads_b.json"
expect 0 "roads on terrain heightmap" "$BIN/world-roads" --heightmap "$OUT/terrain_a.png" --towns 5 --spacing 15
expect 1 "roads impossible slope" "$BIN/world-roads" --seed 2 --max-slope 0.5
expect 2 "roads town off map" "$BIN/world-roads" --seed 2 --size 64 --settlements "$FX/roads_towns.json"

echo "$passed checks passed, $failed failed"
[[ "$failed" == 0 ]]
