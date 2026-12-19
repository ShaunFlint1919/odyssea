#!/usr/bin/env bash
# Smoke test: build, then run every anim-* tool on its fixtures and assert
# exit codes (0 = pass, 1 = check failure, 2 = usage/IO/parse error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
BIN="$TARGET_DIR/debug"
FX="fixtures"
OUT="out"
mkdir -p "$OUT"

passed=0
failed=0
check() {
  local want="$1" desc="$2"
  shift 2
  local got=0
  "$@" >"$OUT/last.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
    printf '  ok   [%s] %s\n' "$got" "$desc"
  else
    failed=$((failed + 1))
    printf '  FAIL [%s, wanted %s] %s\n' "$got" "$want" "$desc"
    sed 's/^/       | /' "$OUT/last.log" | head -20
  fi
}
exists() {
  local desc="$1" file="$2"
  if [[ -s "$file" ]]; then
    passed=$((passed + 1)); printf '  ok   [file] %s\n' "$desc"
  else
    failed=$((failed + 1)); printf '  FAIL [file] %s (%s missing/empty)\n' "$desc" "$file"
  fi
}

echo "anim-bvh"
check 0 "info walk.bvh" "$BIN/anim-bvh" info "$FX/walk.bvh" --ranges
check 0 "info --json" "$BIN/anim-bvh" info "$FX/walk.bvh" --json
check 0 "validate walk.bvh" "$BIN/anim-bvh" validate "$FX/walk.bvh"
check 0 "synth deterministic walk" "$BIN/anim-bvh" synth -o "$OUT/synth_a.bvh" --seed 5
check 0 "synth same seed" "$BIN/anim-bvh" synth -o "$OUT/synth_b.bvh" --seed 5
check 0 "synth output is seed-deterministic" cmp "$OUT/synth_a.bvh" "$OUT/synth_b.bvh"
check 0 "convert bvh -> json" "$BIN/anim-bvh" convert "$FX/walk.bvh" -o "$OUT/walk.json"
check 0 "validate converted json" "$BIN/anim-bvh" validate "$OUT/walk.json"
check 0 "convert json -> bvh" "$BIN/anim-bvh" convert "$OUT/walk.json" -o "$OUT/walk_rt.bvh"
check 1 "validate broken.bvh (NaN, bone drift)" "$BIN/anim-bvh" validate "$FX/broken.bvh"
check 1 "validate broken_skeleton.json (orphan, duplicate)" "$BIN/anim-bvh" validate "$FX/broken_skeleton.json"
check 2 "missing file" "$BIN/anim-bvh" info "$FX/does_not_exist.bvh"
check 2 "bad flag" "$BIN/anim-bvh" info --nope

echo "anim-compress"
check 0 "compress walk within 0.5" "$BIN/anim-compress" compress "$FX/walk.bvh" --max-error 0.5 -o "$OUT/walk.anim.json"
check 0 "compress --json" "$BIN/anim-compress" compress "$FX/walk.bvh" --max-error 0.1 --json
check 0 "decompress" "$BIN/anim-compress" decompress "$OUT/walk.anim.json" -o "$OUT/walk_decompressed.bvh"
check 0 "decompressed clip validates" "$BIN/anim-bvh" validate "$OUT/walk_decompressed.bvh"
check 1 "4-bit cap cannot meet 0.01 bound" "$BIN/anim-compress" compress "$FX/walk.bvh" --max-error 0.01 --bits 4 --max-bits 4
check 2 "invalid options" "$BIN/anim-compress" compress "$FX/walk.bvh" --max-error 0

echo "anim-fsm-lint"
check 0 "locomotion fsm" "$BIN/anim-fsm-lint" "$FX/locomotion_fsm.json"
check 1 "broken fsm (toml)" "$BIN/anim-fsm-lint" "$FX/broken_fsm.toml"
check 1 "mixed inputs fail" "$BIN/anim-fsm-lint" "$FX/locomotion_fsm.json" "$FX/broken_fsm.toml" --json
check 2 "unparseable fsm" "$BIN/anim-fsm-lint" "$FX/walk.bvh"

echo "anim-ik"
check 0 "solve arm/leg/tail" "$BIN/anim-ik" solve "$FX/arm_ik.json" -o "$OUT/ik_solved.json"
exists "solved poses written" "$OUT/ik_solved.json"
check 0 "solve fabrik only --json" "$BIN/anim-ik" solve "$FX/arm_ik.json" --solver fabrik --json
check 1 "joint limits block target" "$BIN/anim-ik" solve "$FX/unreachable_ik.json"
check 0 "seeded bench" "$BIN/anim-ik" bench "$FX/arm_ik.json" --samples 50 --seed 3

echo "anim-root-motion"
check 0 "clean walk" "$BIN/anim-root-motion" "$FX/walk.bvh" --rotation --curve-out "$OUT/walk_root_curve.json" --in-place-out "$OUT/walk_inplace.bvh"
exists "root curve written" "$OUT/walk_root_curve.json"
check 0 "in-place clip validates" "$BIN/anim-bvh" validate "$OUT/walk_inplace.bvh"
check 0 "full extraction --json" "$BIN/anim-root-motion" "$FX/walk.bvh" --extract full --json
check 1 "sliding walk" "$BIN/anim-root-motion" "$FX/walk_sliding.bvh"
check 2 "unknown foot joint" "$BIN/anim-root-motion" "$FX/walk.bvh" --feet LeftToe

echo "anim-retarget-check"
check 0 "walk -> game rig" "$BIN/anim-retarget-check" "$FX/walk_to_game.toml" --segments
check 1 "broken mapping" "$BIN/anim-retarget-check" "$FX/walk_to_game_broken.toml"
check 1 "strict fails on warnings too" "$BIN/anim-retarget-check" "$FX/walk_to_game_broken.toml" --strict --json

echo "anim-blendspace"
check 0 "2D strafe space + grid" "$BIN/anim-blendspace" "$FX/strafe_blendspace.json" --at 0.5,0.25 --grid-out "$OUT/strafe_grid.json"
exists "weight grid written" "$OUT/strafe_grid.json"
check 0 "1D speed space" "$BIN/anim-blendspace" "$FX/speed_blendspace.json" --at 2.0 --json
check 1 "holes + sliver" "$BIN/anim-blendspace" "$FX/broken_blendspace.json"
check 1 "duplicate samples" "$BIN/anim-blendspace" "$FX/dup_blendspace.json"
check 2 "wrong query arity" "$BIN/anim-blendspace" "$FX/strafe_blendspace.json" --at 1

echo "anim-events"
check 0 "walk events vs BVH contacts" "$BIN/anim-events" "$FX/walk_events.json"
check 1 "broken events" "$BIN/anim-events" "$FX/broken_events.json"

echo "anim-tween"
check 0 "list" "$BIN/anim-tween" list
check 0 "bake csv" "$BIN/anim-tween" bake out-elastic --format csv --samples 65 -o "$OUT/out_elastic.csv"
check 0 "bake json" "$BIN/anim-tween" bake "cubic-bezier(0.25,0.1,0.25,1)" -o "$OUT/css_ease.lut.json"
check 0 "verify baked" "$BIN/anim-tween" verify "$OUT/css_ease.lut.json"
check 0 "verify fixture LUT" "$BIN/anim-tween" verify "$FX/ease_in_out_cubic.lut.json"
check 0 "ascii plot" "$BIN/anim-tween" plot in-out-back
check 0 "svg plot" "$BIN/anim-tween" plot "spring(170,12,1)" --svg "$OUT/spring.svg"
exists "svg written" "$OUT/spring.svg"
check 1 "tampered LUT" "$BIN/anim-tween" verify "$FX/tampered.lut.json"
check 2 "invalid bezier" "$BIN/anim-tween" bake "cubic-bezier(2,0,1,1)"
check 2 "unknown easing" "$BIN/anim-tween" plot wobble

echo "anim-sprite-timeline"
check 0 "hero sprites" "$BIN/anim-sprite-timeline" "$FX/hero_sprites.json" --timeline
check 1 "broken sprites" "$BIN/anim-sprite-timeline" "$FX/broken_sprites.json" --json
check 2 "not a timeline" "$BIN/anim-sprite-timeline" "$FX/walk_events.json"

rm -f "$OUT/last.log"
echo
if [[ "$failed" -ne 0 ]]; then
  echo "$failed check(s) FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
