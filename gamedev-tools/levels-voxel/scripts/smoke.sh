#!/usr/bin/env bash
# Smoke test: build, run every lvx-* tool on passing and failing inputs, assert exit codes
# (0 ok, 1 check failed, 2 usage/IO/parse error) and byte-identical seeded output.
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

# --- lvx-tiled
expect 0 "tiled csv map" "$BIN/lvx-tiled" "$FX/tiled/lantern_crypt.tmj" --export "$OUT/crypt_export.json" --binary "$OUT/crypt.lvxt"
expect 0 "tiled zlib map" "$BIN/lvx-tiled" "$FX/tiled/reed_marsh_zlib.tmj" --export "$OUT/marsh_zlib.json"
expect 0 "tiled gzip map" "$BIN/lvx-tiled" "$FX/tiled/reed_marsh_gzip.tmj" --export "$OUT/marsh_gzip.json"
same "zlib and gzip decode identically" "$OUT/marsh_zlib.json" "$OUT/marsh_gzip.json"
expect 0 "tiled infinite map" "$BIN/lvx-tiled" "$FX/tiled/sky_islands_infinite.tmj" --json
expect 1 "tiled bad map" "$BIN/lvx-tiled" "$FX/tiled/bad_crypt.tmj"
expect 2 "tiled missing file" "$BIN/lvx-tiled" "$FX/tiled/nope.tmj"
expect 2 "tiled usage error" "$BIN/lvx-tiled" --bogus

# --- lvx-ldtk
expect 0 "ldtk valid project" "$BIN/lvx-ldtk" "$FX/ldtk/thornwick_valley.ldtk" --export "$OUT/thornwick_world.json"
expect 1 "ldtk broken project" "$BIN/lvx-ldtk" "$FX/ldtk/broken_valley.ldtk" --json
expect 2 "ldtk parse error" "$BIN/lvx-ldtk" "$FX/autotile/cliffs.txt"

# --- lvx-convert
expect 0 "convert neutral roundtrip" "$BIN/lvx-convert" "$FX/neutral/glass_arena.json" --roundtrip --to ldtk -o "$OUT/arena_a.ldtk" --seed 4
expect 0 "convert neutral -> ldtk again" "$BIN/lvx-convert" "$FX/neutral/glass_arena.json" --to ldtk -o "$OUT/arena_b.ldtk" --seed 4
same "convert ldtk output is seed-deterministic" "$OUT/arena_a.ldtk" "$OUT/arena_b.ldtk"
expect 0 "convert output re-validates in lvx-ldtk" "$BIN/lvx-ldtk" "$OUT/arena_a.ldtk"
expect 0 "convert neutral -> tiled gzip" "$BIN/lvx-convert" "$FX/neutral/glass_arena.json" --to tiled --encoding gzip -o "$OUT/arena.tmj"
expect 0 "convert output re-validates in lvx-tiled" "$BIN/lvx-tiled" "$OUT/arena.tmj"
expect 0 "convert ldtk level -> tiled" "$BIN/lvx-convert" "$FX/ldtk/thornwick_valley.ldtk" --level Thornwick_Ford --to tiled -o "$OUT/ford.tmj" --roundtrip
expect 0 "convert tiled -> neutral" "$BIN/lvx-convert" "$FX/tiled/lantern_crypt.tmj" -o "$OUT/crypt_neutral.json" --roundtrip
expect 1 "convert fractional roundtrip fails" "$BIN/lvx-convert" "$FX/neutral/fractional_drift.json" --roundtrip
expect 1 "convert invalid level" "$BIN/lvx-convert" "$FX/neutral/broken_arena.json"
expect 2 "convert unknown format" "$BIN/lvx-convert" "$FX/neutral/glass_arena.json" --to unity

# --- lvx-autotile
expect 0 "autotile blob47 template" "$BIN/lvx-autotile" --template blob47 -o "$OUT/blob47_rules.json"
expect 0 "autotile blob47 apply" "$BIN/lvx-autotile" "$FX/autotile/cliffs.txt" --rules "$OUT/blob47_rules.json" -o "$OUT/cliffs_tiles.json" --png "$OUT/cliffs_masks.png"
expect 0 "autotile wang16 with default" "$BIN/lvx-autotile" "$FX/autotile/cliffs.txt" --rules "$FX/autotile/rules_wang16_default.json" --json
expect 0 "autotile neutral layer" "$BIN/lvx-autotile" "$FX/neutral/glass_arena.json" --layer walls --rules "$OUT/blob47_rules.json"
expect 1 "autotile broken rules" "$BIN/lvx-autotile" --rules "$FX/autotile/rules_broken.json"
expect 2 "autotile no rules" "$BIN/lvx-autotile" "$FX/autotile/cliffs.txt"

# --- lvx-collide
expect 0 "collide foundry" "$BIN/lvx-collide" "$FX/collide/foundry.txt" -o "$OUT/foundry_collision.json"
expect 1 "collide broken ledges" "$BIN/lvx-collide" "$FX/collide/broken_ledges.txt"
expect 1 "collide shape budget" "$BIN/lvx-collide" "$FX/collide/foundry.txt" --max-shapes 5
expect 0 "collide ldtk intgrid" "$BIN/lvx-collide" "$FX/ldtk/thornwick_valley.ldtk" --tile-size 8 --oneway 2 --json

# --- lvx-vox-gen
expect 0 "vox-gen world" "$BIN/lvx-vox-gen" -o "$OUT/world" --chunks 2x2 --seed 7
expect 0 "vox-gen same seed" "$BIN/lvx-vox-gen" -o "$OUT/world_again" --chunks 2x2 --seed 7 --json
same "vox-gen chunk is seed-deterministic" "$OUT/world/chunk_1_0.lvxc" "$OUT/world_again/chunk_1_0.lvxc"
same "vox-gen stats are seed-deterministic" "$OUT/world/stats.json" "$OUT/world_again/stats.json"
expect 2 "vox-gen bad grid" "$BIN/lvx-vox-gen" -o "$OUT/bad" --chunks 2by2
CH="$OUT/world/chunk_0_0.lvxc"

# --- lvx-vox-mesh
expect 0 "vox-mesh greedy" "$BIN/lvx-vox-mesh" "$CH" -o "$OUT/chunk_0_0.obj" --naive-out "$OUT/chunk_0_0_naive.obj"
expect 0 "vox-mesh reference" "$BIN/lvx-vox-mesh" "$CH" -o "$OUT/chunk_0_0_ref.obj" --reference
same "vox-mesh fast == reference" "$OUT/chunk_0_0.obj" "$OUT/chunk_0_0_ref.obj"
expect 2 "vox-mesh corrupt chunk" "$BIN/lvx-vox-mesh" "$FX/vox/corrupt.lvxc"

# --- lvx-vox-compress
expect 0 "vox-compress sizes" "$BIN/lvx-vox-compress" "$CH" "$OUT/world/chunk_1_1.lvxc" --json
expect 0 "vox-compress timed" "$BIN/lvx-vox-compress" "$CH" --iters 2
expect 2 "vox-compress corrupt chunk" "$BIN/lvx-vox-compress" "$FX/vox/corrupt.lvxc"

# --- lvx-vox-light
expect 0 "vox-light edits verified" "$BIN/lvx-vox-light" "$CH" --edits 150 --png "$OUT/light_slice.png" --json
cp "$OUT/last.log" "$OUT/light_a.json"
expect 0 "vox-light reference" "$BIN/lvx-vox-light" "$CH" --edits 150 --json --reference
cp "$OUT/last.log" "$OUT/light_b.json"
same "vox-light fast == reference" "$OUT/light_a.json" "$OUT/light_b.json"
expect 2 "vox-light corrupt chunk" "$BIN/lvx-vox-light" "$FX/vox/corrupt.lvxc"

# --- lvx-vox-raycast
expect 0 "vox-raycast verified" "$BIN/lvx-vox-raycast" "$CH" --rays 20000 --verify 300 --out-chunk "$OUT/edited.lvxc" --json
cp "$OUT/last.log" "$OUT/ray_a.json"
expect 0 "vox-raycast reference" "$BIN/lvx-vox-raycast" "$CH" --rays 20000 --verify 300 --reference --json
cp "$OUT/last.log" "$OUT/ray_b.json"
same "vox-raycast fast == reference" "$OUT/ray_a.json" "$OUT/ray_b.json"
expect 0 "edited chunk still meshes" "$BIN/lvx-vox-mesh" "$OUT/edited.lvxc"
expect 2 "vox-raycast missing chunk" "$BIN/lvx-vox-raycast" "$OUT/none.lvxc"

echo "$passed checks passed, $failed failed"
[[ "$failed" == 0 ]]
