#!/usr/bin/env bash
# Smoke test for gdt-retro: builds the workspace, runs every tool on the
# fixtures and asserts exit codes (0 = pass, 1 = check failed, 2 = usage/IO).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET/debug"
F="$ROOT/fixtures"
OUT="$ROOT/out"
rm -rf "$OUT"
mkdir -p "$OUT"

passed=0
failed=0
expect() {
  local want="$1" desc="$2"
  shift 2
  local got=0
  "$@" >"$OUT/last.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
    printf '  ok   [%s] %s\n' "$got" "$desc"
  else
    failed=$((failed + 1))
    printf '  FAIL [want %s, got %s] %s\n' "$want" "$got" "$desc"
    sed 's/^/       | /' "$OUT/last.log" | head -20
  fi
}
same() {
  local desc="$1" a="$2" b="$3"
  if cmp -s "$a" "$b"; then
    passed=$((passed + 1))
    printf '  ok   [=] %s\n' "$desc"
  else
    failed=$((failed + 1))
    printf '  FAIL [differs] %s\n' "$desc"
  fi
}

echo "== retro-fixtures (determinism)"
expect 0 "regenerate fixtures" "$BIN/retro-fixtures" "$OUT/fixtures"
expect 0 "generated PNGs match committed ones" diff -r "$OUT/fixtures/png" "$F/png"
expect 0 "generated data matches committed data" diff -r "$OUT/fixtures/data" "$F/data"

echo "== retro-tiles"
expect 0 "level tiles within budget (planar-rows)" "$BIN/retro-tiles" "$F/png/level.png" --max-tiles 64 \
  --tiles-out "$OUT/tiles/level.chr" --map-out "$OUT/tiles/level.map" --sheet "$OUT/tiles/level_sheet.png"
expect 0 "4bpp planar-pairs json" "$BIN/retro-tiles" "$F/png/level.png" --bpp 4 --encoding planar-pairs --json
expect 0 "8x16 tiles packed without flips" "$BIN/retro-tiles" "$F/png/level.png" --tile-h 16 --encoding packed --no-flip
expect 1 "unique tile budget exceeded" "$BIN/retro-tiles" "$F/png/level.png" --max-tiles 8
expect 1 "4 colours do not fit 1 bpp" "$BIN/retro-tiles" "$F/png/level.png" --bpp 1
expect 2 "image not a multiple of the tile" "$BIN/retro-tiles" "$F/png/sprite_sheet.png" --tile-h 16
expect 2 "unknown encoding" "$BIN/retro-tiles" "$F/png/level.png" --encoding zigzag
expect 2 "missing input" "$BIN/retro-tiles" "$F/png/nope.png"

echo "== retro-palette-fit"
expect 0 "4 sub-palettes x 4 colours fit" "$BIN/retro-palette-fit" "$F/png/palette_ok.png" --report "$OUT/palette/ok.json"
expect 1 "mixed tiles violate the limits" "$BIN/retro-palette-fit" "$F/png/palette_bad.png" --fix "$OUT/palette/fixed.png"
expect 0 "fixed image passes" "$BIN/retro-palette-fit" "$OUT/palette/fixed.png"
expect 1 "only 3 sub-palettes is not enough" "$BIN/retro-palette-fit" "$F/png/palette_ok.png" --subpalettes 3 --json
"$BIN/retro-palette-fit" "$F/png/palette_ok.png" --subpalettes 3 --seed 9 --json >"$OUT/palette/s9a.json" || true
"$BIN/retro-palette-fit" "$F/png/palette_ok.png" --subpalettes 3 --seed 9 --json >"$OUT/palette/s9b.json" || true
same "refinement is deterministic per seed" "$OUT/palette/s9a.json" "$OUT/palette/s9b.json"
expect 2 "bad backdrop colour" "$BIN/retro-palette-fit" "$F/png/palette_ok.png" --backdrop "#12"

echo "== retro-sprites"
expect 0 "layout of the sheet" "$BIN/retro-sprites" layout "$F/png/sprite_sheet.png" --frame-w 16 --frame-h 24 \
  -o "$OUT/sprites/metasprites.json" --max-per-frame 4
expect 1 "frame needs more sprites than allowed" "$BIN/retro-sprites" layout "$F/png/sprite_sheet.png" --frame-w 16 --frame-h 24 --max-per-frame 2
expect 0 "calm scene fits the scanline limit" "$BIN/retro-sprites" scene "$F/sprites/scene_ok.toml"
expect 1 "crowded scene overflows scanlines" "$BIN/retro-sprites" scene "$F/sprites/scene_crowded.toml"
expect 0 "crowded scene accepted with flicker plan" "$BIN/retro-sprites" scene "$F/sprites/scene_crowded.toml" --allow-flicker --json
expect 1 "flicker cycle too short to show everyone" "$BIN/retro-sprites" scene "$F/sprites/scene_crowded.toml" --allow-flicker --max-cycle 1
expect 2 "frame size does not divide the sheet" "$BIN/retro-sprites" layout "$F/png/sprite_sheet.png" --frame-w 15 --frame-h 24

echo "== retro-compress"
expect 0 "bench level data" "$BIN/retro-compress" bench "$F/data/level.bin" --budget 2048
expect 0 "pack best codec" "$BIN/retro-compress" pack "$F/data/level.bin" -o "$OUT/compress/level.rz" --json
expect 0 "unpack" "$BIN/retro-compress" unpack "$OUT/compress/level.rz" -o "$OUT/compress/level.bin"
same "round trip is byte exact" "$F/data/level.bin" "$OUT/compress/level.bin"
expect 0 "huffman pack + unpack" "$BIN/retro-compress" pack "$F/data/level.bin" -o "$OUT/compress/level.huf" --codec huff
expect 0 "lz with a 4 KiB window" "$BIN/retro-compress" pack "$F/data/level.bin" -o "$OUT/compress/level.lz" --codec lz --window 4096
expect 0 "synthetic bench" "$BIN/retro-compress" bench --synthetic 4096 --seed 7
expect 1 "noise cannot meet the budget" "$BIN/retro-compress" pack "$F/data/noise.bin" -o "$OUT/compress/noise.rz" --budget 1500
expect 2 "corrupt container" "$BIN/retro-compress" unpack "$F/data/noise.bin" -o "$OUT/compress/x.bin"
expect 2 "unknown codec" "$BIN/retro-compress" pack "$F/data/level.bin" -o "$OUT/compress/x.rz" --codec zip

echo "== retro-tracker"
expect 0 "valid song renders" "$BIN/retro-tracker" "$F/music/lantern_hill.rtm" --wav "$OUT/audio/lantern_hill.wav"
expect 0 "render again with the same seed" "$BIN/retro-tracker" "$F/music/lantern_hill.rtm" --wav "$OUT/audio/lantern_hill_2.wav" --json
same "rendering is deterministic" "$OUT/audio/lantern_hill.wav" "$OUT/audio/lantern_hill_2.wav"
expect 1 "broken module reports errors" "$BIN/retro-tracker" "$F/music/broken.rtm" --json
expect 2 "missing module" "$BIN/retro-tracker" "$F/music/none.rtm"

echo "== retro-sfx-table"
expect 0 "effects validate, render and export" "$BIN/retro-sfx-table" "$F/sfx/effects.toml" \
  --wav-dir "$OUT/audio/sfx" --bin "$OUT/audio/sfx.bin" --asm "$OUT/audio/sfx.s"
expect 1 "broken table" "$BIN/retro-sfx-table" "$F/sfx/broken.toml" --json
expect 2 "not TOML" "$BIN/retro-sfx-table" "$F/music/lantern_hill.rtm"

echo "== retro-bank-plan"
expect 0 "game fits the banks with <=1 cross ref" "$BIN/retro-bank-plan" "$F/banks/game.toml" --max-cross 1
expect 1 "zero cross refs impossible" "$BIN/retro-bank-plan" "$F/banks/game.toml" --max-cross 0
expect 1 "overflowing plan" "$BIN/retro-bank-plan" "$F/banks/overflow.toml" --json
expect 2 "plan file missing" "$BIN/retro-bank-plan" "$F/banks/none.toml"

echo "== retro-cycles"
expect 0 "main loop fits the frame" "$BIN/retro-cycles" "$F/cycles/game_loop.rcs" --costs "$F/cycles/costs.toml"
expect 1 "main loop over a tight budget" "$BIN/retro-cycles" "$F/cycles/game_loop.rcs" --costs "$F/cycles/costs.toml" --budget 1900
expect 0 "tight budget is fine on average" "$BIN/retro-cycles" "$F/cycles/game_loop.rcs" --costs "$F/cycles/costs.toml" --budget 1900 --average --json
expect 1 "screen copy blows the budget" "$BIN/retro-cycles" "$F/cycles/heavy_frame.rcs" --costs "$F/cycles/costs.toml"
expect 2 "unknown mnemonics are parse errors" "$BIN/retro-cycles" "$F/music/lantern_hill.rtm" --costs "$F/cycles/costs.toml"

echo "== retro-font"
expect 0 "build with kerning + auto-kern" "$BIN/retro-font" build "$F/png/font.png" --metrics "$F/font/metrics.toml" --auto-kern \
  -o "$OUT/font/font.rfnt" --require "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,!?"
expect 1 "required glyphs missing" "$BIN/retro-font" build "$F/png/font.png" --require "@#"
expect 0 "dialogue fits 120x40" "$BIN/retro-font" fit "$F/png/font.png" --metrics "$F/font/metrics.toml" \
  --text-file "$F/font/dialogue.txt" --box 120x40 --render "$OUT/font/dialogue.png"
expect 1 "dialogue too tall for 64x16" "$BIN/retro-font" fit "$F/png/font.png" --metrics "$F/font/metrics.toml" \
  --text-file "$F/font/dialogue.txt" --box 64x16 --json
expect 1 "unsupported glyph" "$BIN/retro-font" fit "$F/png/font.png" --text "50% OFF" --box 200x10
expect 2 "malformed box" "$BIN/retro-font" fit "$F/png/font.png" --text "HI" --box big

echo "== retro-crt"
expect 0 "soft preset" "$BIN/retro-crt" "$F/png/level.png" -o "$OUT/crt/level_soft.png"
expect 0 "arcade preset json" "$BIN/retro-crt" "$F/png/level.png" -o "$OUT/crt/level_arcade.png" --preset arcade --json
expect 0 "plain 3x upscale" "$BIN/retro-crt" "$F/png/sprite_sheet.png" -o "$OUT/crt/sheet_x3.png" --preset plain --scale 3
expect 0 "sharp preset within brightness limit" "$BIN/retro-crt" "$F/png/level.png" -o "$OUT/crt/level_sharp.png" --preset sharp --max-brightness-loss 0.5
expect 1 "arcade darkens too much" "$BIN/retro-crt" "$F/png/level.png" -o "$OUT/crt/level_dark.png" --preset arcade --max-brightness-loss 0.2
expect 2 "unknown mask" "$BIN/retro-crt" "$F/png/level.png" -o "$OUT/crt/x.png" --mask hexagon

echo "== help"
for t in retro-tiles retro-palette-fit retro-sprites retro-compress retro-tracker retro-sfx-table retro-bank-plan retro-cycles retro-font retro-crt retro-fixtures; do
  expect 0 "$t --help" "$BIN/$t" --help
done

echo
if [[ "$failed" -ne 0 ]]; then
  echo "$failed checks FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
