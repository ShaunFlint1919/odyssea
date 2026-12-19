#!/usr/bin/env bash
# Smoke test: build every vfx tool, run each on pass and fail fixtures,
# and assert exit codes (0 ok, 1 check failure, 2 usage/IO error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
PROFILE="${PROFILE:-dev}"
OUT="$ROOT/out"
mkdir -p "$OUT/logs"

echo "building (profile: $PROFILE)..."
cargo build --profile "$PROFILE" --bins --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
case "$PROFILE" in
  dev) BIN="$TARGET_DIR/debug" ;;
  *) BIN="$TARGET_DIR/$PROFILE" ;;
esac
FX="$ROOT/fixtures"

passed=0
failed=0
# check <expected-exit> <name> <cmd...>
check() {
  local expect="$1" name="$2"
  shift 2
  local code=0
  "$@" >"$OUT/logs/$name.log" 2>&1 || code=$?
  if [[ "$code" -eq "$expect" ]]; then
    passed=$((passed + 1))
    printf '  ok   %-34s (exit %d)\n' "$name" "$code"
  else
    failed=$((failed + 1))
    printf '  FAIL %-34s expected %d got %d\n' "$name" "$expect" "$code"
    sed 's/^/       | /' "$OUT/logs/$name.log" | head -20
  fi
}
# check_json <name> <cmd...>: command must print valid JSON with a "pass" key.
check_json() {
  local name="$1"
  shift
  "$@" >"$OUT/logs/$name.json" 2>/dev/null || true
  if grep -q '"pass"' "$OUT/logs/$name.json" && { ! command -v python3 >/dev/null || python3 -m json.tool "$OUT/logs/$name.json" >/dev/null; }; then
    passed=$((passed + 1))
    printf '  ok   %-34s (json)\n' "$name"
  else
    failed=$((failed + 1))
    printf '  FAIL %-34s invalid JSON\n' "$name"
  fi
}

echo "vfx-particles"
rm -rf "$OUT/spark_frames"
check 0 particles-campfire "$BIN/vfx-particles" "$FX/campfire.toml" --max-alive 1000 --max-overdraw 4 --stats-csv "$OUT/campfire_stats.csv" --frames-dir "$OUT/campfire_frames" --render-every 60
check 0 particles-magic-ring "$BIN/vfx-particles" "$FX/magic_ring.toml" --seed 7 --max-dropped 0
check 0 particles-spark-frames "$BIN/vfx-particles" "$FX/flipbook_spark.toml" --fps 30 --render-every 2 --frames-dir "$OUT/spark_frames"
check 1 particles-storm-overdraw "$BIN/vfx-particles" "$FX/storm_overdraw.toml" --max-overdraw 8
check 2 particles-missing-file "$BIN/vfx-particles" "$FX/does_not_exist.toml"
check_json particles-json "$BIN/vfx-particles" "$FX/campfire.toml" --json

echo "vfx-budget"
check 0 budget-campfire-all "$BIN/vfx-budget" --platforms "$FX/platforms.toml" "$FX/campfire.toml"
check 0 budget-ring-console-sim "$BIN/vfx-budget" --platforms "$FX/platforms.toml" --platform console --simulate "$FX/magic_ring.toml"
check 1 budget-ring-mobile "$BIN/vfx-budget" --platforms "$FX/platforms.toml" --platform mobile "$FX/magic_ring.toml"
check 1 budget-storm "$BIN/vfx-budget" --platforms "$FX/platforms.toml" "$FX/storm_overdraw.toml"
check 2 budget-unknown-platform "$BIN/vfx-budget" --platforms "$FX/platforms.toml" --platform switch9 "$FX/campfire.toml"
check_json budget-json "$BIN/vfx-budget" --platforms "$FX/platforms.toml" --json "$FX/campfire.toml"

echo "vfx-overdraw"
check 0 overdraw-campfire "$BIN/vfx-overdraw" "$FX/campfire.toml" --heatmap "$OUT/campfire_overdraw.png" --max-layers 64 --max-hot-pct 15
check 1 overdraw-storm "$BIN/vfx-overdraw" "$FX/storm_overdraw.toml" --heatmap "$OUT/storm_overdraw.png" --max-layers 64 --max-hot-pct 15
check_json overdraw-json "$BIN/vfx-overdraw" "$FX/magic_ring.toml" --json

echo "vfx-flipbook"
check 0 flipbook-pack "$BIN/vfx-flipbook" pack --frames-dir "$OUT/spark_frames" --pad 1 --fps 30 --out "$OUT/spark_sheet.png" --meta "$OUT/spark_sheet.json"
check 0 flipbook-validate-ok "$BIN/vfx-flipbook" validate --sheet "$OUT/spark_sheet.png" --def "$FX/flipbook_ok.toml"
check 1 flipbook-validate-bad "$BIN/vfx-flipbook" validate --sheet "$OUT/spark_sheet.png" --def "$FX/flipbook_bad.toml"
check 2 flipbook-empty-dir "$BIN/vfx-flipbook" pack --frames-dir "$FX" --out "$OUT/none.png"
check_json flipbook-json "$BIN/vfx-flipbook" validate --sheet "$OUT/spark_sheet.png" --def "$FX/flipbook_ok.toml" --json

echo "vfx-trails"
check 0 trails-sword-arc "$BIN/vfx-trails" "$FX/sword_arc.csv" --width 0.4 --width-curve "0:0.3,0.15:1,1:0.1" --out "$OUT/sword_arc.obj" --max-tris 400
check 1 trails-tight-coil "$BIN/vfx-trails" "$FX/tight_coil.csv" --width 0.5 --out "$OUT/tight_coil.obj"
check 1 trails-tri-budget "$BIN/vfx-trails" "$FX/sword_arc.csv" --subdiv 16 --min-seg 0 --max-tris 200
check 2 trails-bad-curve "$BIN/vfx-trails" "$FX/sword_arc.csv" --width-curve "0:1,oops"
check_json trails-json "$BIN/vfx-trails" "$FX/sword_arc.csv" --json

echo "vfx-gradient"
check 0 gradient-ok "$BIN/vfx-gradient" "$FX/ramps_ok.toml" --png "$OUT/ramps.png" --lut-json "$OUT/ramps.json"
check 1 gradient-bad "$BIN/vfx-gradient" "$FX/ramps_bad.toml"
check 2 gradient-not-toml "$BIN/vfx-gradient" "$FX/sword_arc.csv"
check_json gradient-json "$BIN/vfx-gradient" "$FX/ramps_bad.toml" --json

echo "vfx-noise-tex"
check 0 noise-perlin-tiled "$BIN/vfx-noise-tex" --size 256 --channel perlin:4:5:0.5 --out "$OUT/noise_perlin.png" --max-seam-ratio 1.6
check 0 noise-packed "$BIN/vfx-noise-tex" --size 256 --channel perlin:4:5 --channel worley:6:3 --channel '!cells:3' --channel value:8:4 --seed 3 --out "$OUT/noise_packed.png" --max-seam-ratio 1.6
check 1 noise-untiled "$BIN/vfx-noise-tex" --size 256 --channel perlin:4:5 --no-tile --max-seam-ratio 1.6
check 2 noise-bad-spec "$BIN/vfx-noise-tex" --channel plasma:4
check_json noise-json "$BIN/vfx-noise-tex" --size 64 --channel worley:4 --json

echo "vfx-camera-shake"
check 0 shake-footstep "$BIN/vfx-camera-shake" "$FX/shake_footstep.toml" --csv "$OUT/shake_footstep.csv"
check 1 shake-harsh "$BIN/vfx-camera-shake" "$FX/shake_harsh.toml" --csv "$OUT/shake_harsh.csv"
check 1 shake-strict-override "$BIN/vfx-camera-shake" "$FX/shake_footstep.toml" --max-angular-velocity 5
check_json shake-json "$BIN/vfx-camera-shake" "$FX/shake_footstep.toml" --json

echo "vfx-camera-rail"
check 0 rail-flyover "$BIN/vfx-camera-rail" "$FX/rail_flyover.toml" --csv "$OUT/rail_flyover.csv"
check 1 rail-whip "$BIN/vfx-camera-rail" "$FX/rail_whip.toml"
check 1 rail-flyover-rushed "$BIN/vfx-camera-rail" "$FX/rail_flyover.toml" --duration 3
check_json rail-json "$BIN/vfx-camera-rail" "$FX/rail_flyover.toml" --json

echo "vfx-cutscene-lint"
check 0 cutscene-intro "$BIN/vfx-cutscene-lint" "$FX/cutscene_intro.toml"
check 1 cutscene-broken "$BIN/vfx-cutscene-lint" "$FX/cutscene_broken.toml"
check 2 cutscene-missing "$BIN/vfx-cutscene-lint" "$FX/nope.toml"
check_json cutscene-json "$BIN/vfx-cutscene-lint" "$FX/cutscene_intro.toml" "$FX/cutscene_broken.toml" --json

echo "vfx-lens"
check 0 lens-dof-ok "$BIN/vfx-lens" dof --focal 50 --fstop 2.8 --focus 3 --require-near 2.8 --require-far 3.2
check 1 lens-dof-shallow "$BIN/vfx-lens" dof --focal 85 --fstop 1.4 --focus 2 --require-near 1.5 --require-far 3
check 0 lens-fov "$BIN/vfx-lens" fov --focal 35 --sensor super35 --aspect 2.39
check 0 lens-convert "$BIN/vfx-lens" convert --hfov 90 --from-aspect 16:9 --to-aspect 21:9
check 2 lens-bad-sensor "$BIN/vfx-lens" fov --focal 35 --sensor potato
check_json lens-json "$BIN/vfx-lens" dof --focal 24 --fstop 8 --focus 5 --json

echo "--help for every tool"
for t in particles budget overdraw flipbook trails gradient noise-tex camera-shake camera-rail cutscene-lint lens; do
  check 0 "help-$t" "$BIN/vfx-$t" --help
done

if [[ "$failed" -ne 0 ]]; then
  echo "$failed checks FAILED ($passed passed)"
  exit 1
fi
echo "$passed checks passed"
