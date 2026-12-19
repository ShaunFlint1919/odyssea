#!/usr/bin/env bash
# Smoke test for gdt-assets3d: builds the workspace, regenerates fixtures
# (checking determinism), runs every a3d-* tool on passing and failing
# inputs and asserts exit codes (0 = pass, 1 = check failed, 2 = usage/IO).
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
# Assert that the last command's output contains a pattern.
contains() {
  local desc="$1" pat="$2"
  if grep -q -- "$pat" "$OUT/last.log"; then
    passed=$((passed + 1))
    printf '  ok   [~] %s\n' "$desc"
  else
    failed=$((failed + 1))
    printf '  FAIL [missing %s] %s\n' "$pat" "$desc"
  fi
}

echo "== fixtures (determinism)"
expect 0 "regenerate fixtures" "$BIN/a3d-fixtures" --out-dir "$OUT/fixtures" --seed 42
expect 0 "generated fixtures match committed ones" diff -r "$OUT/fixtures" "$F"
expect 2 "unknown flag is a usage error" "$BIN/a3d-fixtures" --bogus

echo "== a3d-gltf-validate"
expect 0 "textured cube GLB is valid" "$BIN/a3d-gltf-validate" "$F/cube.glb" --strict
expect 0 "data-URI .gltf scene with animation is valid" "$BIN/a3d-gltf-validate" "$F/scene.gltf" --strict --json
expect 0 "unoptimised sphere: warnings only" "$BIN/a3d-gltf-validate" "$F/sphere_unopt.glb"
expect 1 "unoptimised sphere fails --strict (unused objects)" "$BIN/a3d-gltf-validate" "$F/sphere_unopt.glb" --strict
expect 1 "broken GLB is invalid" "$BIN/a3d-gltf-validate" "$F/broken.glb" --json
contains "reports node cycle" "NODE_LOOP"
contains "reports out-of-range index" "MESH_INDEX_OUT_OF_RANGE"
contains "reports accessor out of bounds" "ACCESSOR_OUT_OF_BOUNDS"
expect 2 "non-glTF input is a parse error" "$BIN/a3d-gltf-validate" "$F/cube.obj"
expect 2 "missing file is an IO error" "$BIN/a3d-gltf-validate" "$F/nope.glb"

echo "== a3d-gltf-inspect"
expect 0 "inspect instanced scene" "$BIN/a3d-gltf-inspect" "$F/scene.gltf" --json
contains "3 draw calls from 3 instances" '"draw_calls": 3'
expect 0 "within budgets" "$BIN/a3d-gltf-inspect" "$F/sphere_unopt.glb" --max-draw-calls 2 --max-triangles 1000
expect 1 "draw-call budget exceeded" "$BIN/a3d-gltf-inspect" "$F/sphere_unopt.glb" --max-draw-calls 1
expect 1 "texture budget exceeded" "$BIN/a3d-gltf-inspect" "$F/cube.glb" --max-texture-mb 0.001

echo "== a3d-gltf-optimize"
expect 0 "optimise unwelded sphere" "$BIN/a3d-gltf-optimize" "$F/sphere_unopt.glb" -o "$OUT/sphere_opt.glb" --json
contains "geometry preserved" '"geometry_preserved": true'
expect 0 "optimised output validates strictly" "$BIN/a3d-gltf-validate" "$OUT/sphere_opt.glb" --strict
expect 0 "quantised optimise" "$BIN/a3d-gltf-optimize" "$F/sphere_unopt.glb" -o "$OUT/sphere_q.glb" --quantize
expect 0 "quantised output validates strictly" "$BIN/a3d-gltf-validate" "$OUT/sphere_q.glb" --strict
expect 0 "optimise textured cube (embedded image kept)" "$BIN/a3d-gltf-optimize" "$F/cube.glb" -o "$OUT/cube_opt.glb"
expect 0 "optimise data-URI scene with animation" "$BIN/a3d-gltf-optimize" "$F/scene.gltf" -o "$OUT/scene_opt.glb"
expect 0 "optimised scene validates" "$BIN/a3d-gltf-validate" "$OUT/scene_opt.glb" --strict
expect 2 "broken input is rejected" "$BIN/a3d-gltf-optimize" "$F/broken.glb" -o "$OUT/broken_opt.glb"

echo "== a3d-obj2gltf"
expect 0 "convert OBJ+MTL cube" "$BIN/a3d-obj2gltf" "$F/cube.obj" -o "$OUT/cube_obj.glb" --strict
expect 0 "converted cube validates" "$BIN/a3d-gltf-validate" "$OUT/cube_obj.glb"
expect 0 "converted cube has clean tangent frames" "$BIN/a3d-tangent-check" "$OUT/cube_obj.glb"
expect 0 "pyramid without normals/MTL converts" "$BIN/a3d-obj2gltf" "$F/pyramid.obj" -o "$OUT/pyramid.glb" --json
contains "normals were generated" '"generated_normals": 5'
expect 1 "pyramid fails --strict (missing MTL/material)" "$BIN/a3d-obj2gltf" "$F/pyramid.obj" -o "$OUT/pyramid.glb" --strict
expect 2 "out-of-range face index" "$BIN/a3d-obj2gltf" "$F/bad.obj" -o "$OUT/bad.glb"

echo "== a3d-bc1"
expect 0 "BC1 cluster fit on gradient" "$BIN/a3d-bc1" encode "$F/gradient.png" -o "$OUT/gradient_bc1.dds" --min-psnr 36 --decoded "$OUT/gradient_bc1.png"
expect 0 "BC1 range fit on gradient" "$BIN/a3d-bc1" encode "$F/gradient.png" -o "$OUT/gradient_bc1r.dds" --method range --min-psnr 34
expect 0 "BC3 with alpha" "$BIN/a3d-bc1" encode "$F/alpha.png" -o "$OUT/alpha_bc3.dds" --format bc3 --json
contains "alpha PSNR reported" '"psnr_alpha"'
expect 0 "decode DDS" "$BIN/a3d-bc1" decode "$OUT/alpha_bc3.dds" -o "$OUT/alpha_bc3.png"
expect 1 "noise fails PSNR floor" "$BIN/a3d-bc1" encode "$F/noise.png" -o "$OUT/noise_bc1.dds" --min-psnr 30
expect 2 "decode non-DDS" "$BIN/a3d-bc1" decode "$F/gradient.png" -o "$OUT/x.png"

echo "== a3d-etc2"
expect 0 "ETC2 on gradient" "$BIN/a3d-etc2" encode "$F/gradient.png" -o "$OUT/gradient.ktx" --min-psnr 40 --decoded "$OUT/gradient_etc2.png"
expect 0 "ETC1-only on gradient" "$BIN/a3d-etc2" encode "$F/gradient.png" -o "$OUT/gradient_etc1.ktx" --etc1 --min-psnr 36 --json
contains "ETC1 output has no planar blocks" '"planar": 0'
expect 0 "decode KTX" "$BIN/a3d-etc2" decode "$OUT/gradient.ktx" -o "$OUT/gradient_ktx.png"
expect 1 "noise fails PSNR floor" "$BIN/a3d-etc2" encode "$F/noise.png" -o "$OUT/noise.ktx" --min-psnr 30
expect 2 "decode non-KTX" "$BIN/a3d-etc2" decode "$F/cube.glb" -o "$OUT/x.png"

echo "== a3d-ktx2"
for fmt in rgba8 bc1 bc3 etc2; do
  expect 0 "create $fmt mip chain" "$BIN/a3d-ktx2" create "$F/gradient.png" -o "$OUT/gradient_$fmt.ktx2" --format "$fmt"
  expect 0 "validate $fmt" "$BIN/a3d-ktx2" validate "$OUT/gradient_$fmt.ktx2"
done
expect 0 "extract BC3 level 2" "$BIN/a3d-ktx2" extract "$OUT/gradient_bc3.ktx2" --level 2 -o "$OUT/gradient_l2.png"
expect 1 "corrupted level index" "$BIN/a3d-ktx2" validate "$F/bad.ktx2" --json
contains "byteLength error reported" "byteLength 999"
expect 2 "extract from corrupted file" "$BIN/a3d-ktx2" extract "$F/bad.ktx2" -o "$OUT/x.png"
expect 2 "validate non-KTX2" "$BIN/a3d-ktx2" validate "$F/cube.glb"

echo "== a3d-vcache"
expect 1 "shuffled sphere exceeds ACMR 1.0" "$BIN/a3d-vcache" "$F/sphere_shuffled.glb" --max-acmr 1.0 -o "$OUT/sphere_vc.glb" --seed 7
expect 0 "reordered sphere meets ACMR 1.0" "$BIN/a3d-vcache" "$OUT/sphere_vc.glb" --max-acmr 1.0 --max-overdraw 2.0 --json
expect 0 "reordered sphere still validates" "$BIN/a3d-gltf-validate" "$OUT/sphere_vc.glb" --strict
expect 1 "overdraw limit" "$BIN/a3d-vcache" "$OUT/sphere_vc.glb" --max-overdraw 1.1
expect 2 "broken file" "$BIN/a3d-vcache" "$F/broken.glb"

echo "== a3d-meshlet"
expect 0 "meshlets for sphere" "$BIN/a3d-meshlet" "$OUT/sphere_vc.glb" --min-fill 0.5 -o "$OUT/meshlets.json"
expect 0 "meshlets with tight limits" "$BIN/a3d-meshlet" "$OUT/sphere_opt.glb" --max-vertices 32 --max-triangles 64 --json
expect 1 "tiny cube cannot fill meshlets" "$BIN/a3d-meshlet" "$F/cube.glb" --min-fill 0.5
expect 2 "broken file" "$BIN/a3d-meshlet" "$F/broken.glb"

echo "== a3d-tangent-check"
expect 0 "cube frames are clean" "$BIN/a3d-tangent-check" "$F/cube.glb" --json
expect 1 "corrupted frames detected" "$BIN/a3d-tangent-check" "$F/bad_tangents.glb"
expect 0 "fix-up repairs frames" "$BIN/a3d-tangent-check" "$F/bad_tangents.glb" --fix "$OUT/fixed.glb"
expect 0 "fixed file re-checks clean" "$BIN/a3d-tangent-check" "$OUT/fixed.glb"
expect 0 "regenerate tangents" "$BIN/a3d-tangent-check" "$F/bad_tangents.glb" --fix "$OUT/regen.glb" --regenerate
expect 2 "missing file" "$BIN/a3d-tangent-check" "$F/nope.glb"

echo
echo "$passed checks passed, $failed failed"
[[ "$failed" == 0 ]]
