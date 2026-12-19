#!/usr/bin/env bash
# Smoke test for gdt-graphics: builds the workspace, runs every tool on the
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

echo "== fixtures (determinism)"
expect 0 "regenerate fixtures" "$BIN/gfx-fixtures" "$OUT/fixtures"
expect 0 "generated fixtures match committed ones" diff -r "$OUT/fixtures/png" "$F/png"
expect 0 "generated meshes match committed ones" diff -r "$OUT/fixtures/obj" "$F/obj"

echo "== gfx-shader-lint"
expect 0 "clean WGSL with diamond includes" "$BIN/gfx-shader-lint" "$F/shaders/ok/main.wgsl" --strict --layout
expect 0 "clean GLSL std140 block" "$BIN/gfx-shader-lint" "$F/shaders/ok/forward.frag" --strict --json
expect 1 "include cycle + missing include" "$BIN/gfx-shader-lint" "$F/shaders/bad/cycle_a.wgsl"
expect 1 "uniform array stride + binding collision" "$BIN/gfx-shader-lint" "$F/shaders/bad/layout.wgsl"
expect 1 "GLSL collision + unused binding" "$BIN/gfx-shader-lint" "$F/shaders/bad/collide.frag"
expect 2 "missing entry file" "$BIN/gfx-shader-lint" "$F/shaders/nope.wgsl"

echo "== gfx-mipgen"
expect 0 "kaiser chain + memory report" "$BIN/gfx-mipgen" "$F/png/gradient.png" -o "$OUT/mips" --require-pow2
expect 0 "coverage-preserving box chain" "$BIN/gfx-mipgen" "$F/png/foliage.png" -o "$OUT/mips" --filter box --coverage 0.5 --json
expect 1 "non-power-of-two rejected" "$BIN/gfx-mipgen" "$F/png/npot.png" --require-pow2
expect 1 "over memory budget" "$BIN/gfx-mipgen" "$F/png/gradient.png" --format RGBA8 --budget-kb 16
expect 2 "unknown format" "$BIN/gfx-mipgen" "$F/png/gradient.png" --format XYZ

echo "== gfx-normal-bake"
expect 0 "bake heightmap" "$BIN/gfx-normal-bake" bake "$F/png/heightmap.png" -o "$OUT/normal.png" --strength 8
expect 0 "bake DirectX / scharr / mirror" "$BIN/gfx-normal-bake" bake "$F/png/heightmap.png" -o "$OUT/normal_dx.png" --directx --kernel scharr --wrap mirror --json
expect 0 "baked normal map validates" "$BIN/gfx-normal-bake" check "$OUT/normal.png"
expect 1 "broken normal map rejected" "$BIN/gfx-normal-bake" check "$F/png/bad_normal.png"

echo "== gfx-sprite-pack"
expect 0 "pack sprites" "$BIN/gfx-sprite-pack" pack "$F/sprites" -o "$OUT/atlas.png"
expect 0 "pack sprites (pot, json)" "$BIN/gfx-sprite-pack" pack "$F/sprites" -o "$OUT/atlas_pot.png" --pot --json
expect 1 "atlas too small" "$BIN/gfx-sprite-pack" pack "$F/sprites" -o "$OUT/atlas_small.png" --max-size 32
expect 0 "slice grid sheet" "$BIN/gfx-sprite-pack" slice "$F/png/sheet.png" --cell 16x16 -o "$OUT/sheet.json" --export-dir "$OUT/cells"
expect 1 "grid does not tile sheet" "$BIN/gfx-sprite-pack" slice "$F/png/sheet.png" --cell 12x12 -o "$OUT/sheet_bad.json"
expect 2 "bad --cell syntax" "$BIN/gfx-sprite-pack" slice "$F/png/sheet.png" --cell 16 -o "$OUT/x.json"

echo "== gfx-palette"
expect 0 "median cut + floyd-steinberg" "$BIN/gfx-palette" quantize "$F/png/gradient.png" -o "$OUT/quant.png" -c 8
expect 0 "fixed palette + ordered dither" "$BIN/gfx-palette" quantize "$F/png/gradient.png" -o "$OUT/quant_fixed.png" --palette "$F/palette.hex" --dither ordered
expect 0 "quantized output is palette-compliant" "$BIN/gfx-palette" check "$OUT/quant_fixed.png" --palette "$F/palette.hex"
expect 0 "pixel art on palette" "$BIN/gfx-palette" check "$F/png/pixel_ok.png" --palette "$F/palette.hex"
expect 1 "pixel art with stray colours" "$BIN/gfx-palette" check "$F/png/pixel_bad.png" --palette "$F/palette.hex"
expect 0 "quantize again (determinism)" "$BIN/gfx-palette" quantize "$F/png/gradient.png" -o "$OUT/quant2.png" -c 8
same "quantize output is deterministic" "$OUT/quant.png" "$OUT/quant2.png"

echo "== gfx-lod"
expect 0 "LOD chain within error" "$BIN/gfx-lod" "$F/obj/sphere.obj" -o "$OUT/lod" --max-error-pct 5
expect 0 "LOD output re-simplifies" "$BIN/gfx-lod" "$OUT/lod/sphere_lod1.obj" --ratios 0.5 --json
expect 1 "aggressive LOD over error budget" "$BIN/gfx-lod" "$F/obj/sphere.obj" --ratios 0.05 --max-error-pct 1
expect 2 "invalid ratio" "$BIN/gfx-lod" "$F/obj/sphere.obj" --ratios 1.5

echo "== gfx-uv-check"
expect 0 "clean lightmap UVs" "$BIN/gfx-uv-check" "$F/obj/lightmap_ok.obj"
expect 1 "overlapping / out-of-range lightmap UVs" "$BIN/gfx-uv-check" "$F/obj/lightmap_bad.obj" --json
expect 0 "tiling UVs allowed" "$BIN/gfx-uv-check" "$F/obj/sphere.obj" --allow-tiling
expect 1 "LOD output has no UVs" "$BIN/gfx-uv-check" "$OUT/lod/sphere_lod1.obj"

echo "== gfx-gpu-budget"
expect 0 "scene within console / pc budgets" "$BIN/gfx-gpu-budget" "$F/scenes/level_ok.json" --only console,pc-high
expect 1 "scene over mobile triangle budget" "$BIN/gfx-gpu-budget" "$F/scenes/level_ok.json" --only mobile
expect 1 "heavy scene over custom tiers" "$BIN/gfx-gpu-budget" "$F/scenes/level_heavy.json" --tiers "$F/scenes/tiers.toml" --json
expect 2 "malformed tiers file" "$BIN/gfx-gpu-budget" "$F/scenes/level_ok.json" --tiers "$F/scenes/level_ok.json"

echo "== gfx-lut"
expect 0 "generate graded LUT" "$BIN/gfx-lut" gen -o "$OUT/warm.cube" --params "$F/lut/warm_film.toml" --size 17
expect 0 "generated LUT validates" "$BIN/gfx-lut" check "$OUT/warm.cube" --strict-range
expect 0 "apply LUT to PNG" "$BIN/gfx-lut" apply "$OUT/warm.cube" "$F/png/gradient.png" -o "$OUT/graded.png"
expect 1 "truncated .cube rejected" "$BIN/gfx-lut" check "$F/lut/broken.cube"
expect 2 "unknown grade parameter" "$BIN/gfx-lut" gen -o "$OUT/x.cube" --params "$F/lut/bad_grade.toml"

echo "== gfx-sdf"
expect 0 "exact EDT SDF" "$BIN/gfx-sdf" "$F/png/glyph.png" -o "$OUT/glyph_sdf.png" --size 32 --spread 6
expect 0 "8SSEDT SDF" "$BIN/gfx-sdf" "$F/png/glyph.png" -o "$OUT/glyph_sdf_8ssedt.png" --method 8ssedt --spread 6 --json
expect 1 "shape touching border is clipped" "$BIN/gfx-sdf" "$F/png/glyph_edge.png" -o "$OUT/edge_sdf.png"
expect 0 "clipping allowed explicitly" "$BIN/gfx-sdf" "$F/png/glyph_edge.png" -o "$OUT/edge_sdf.png" --allow-clip

echo
if [[ "$failed" -ne 0 ]]; then
  echo "$failed checks FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
