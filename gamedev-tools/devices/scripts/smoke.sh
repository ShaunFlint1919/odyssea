#!/usr/bin/env bash
# Smoke test: build, run every tool on pass and fail fixtures, assert exit codes.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/debug"
F="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0

# expect <exit-code> <label> <tool> [args...]
expect() {
    local want="$1" label="$2" tool="$3"
    shift 3
    local log="$OUT/${label}.log"
    set +e
    "$BIN/$tool" "$@" >"$log" 2>&1
    local got=$?
    set -e
    if [[ "$got" == "$want" ]]; then
        passed=$((passed + 1))
        printf '  ok   %-34s exit %s\n' "$label" "$got"
    else
        failed=$((failed + 1))
        printf '  FAIL %-34s exit %s (want %s), see %s\n' "$label" "$got" "$want" "$log"
    fi
}

# same <label> <file-a> <file-b>: determinism check
same() {
    if cmp -s "$2" "$3"; then
        passed=$((passed + 1))
        printf '  ok   %-34s identical\n' "$1"
    else
        failed=$((failed + 1))
        printf '  FAIL %-34s %s differs from %s\n' "$1" "$2" "$3"
    fi
}

echo "== generators (seeded, must reproduce fixtures)"
expect 0 deadzone-gen dev-deadzone gen --seed 1 --out "$OUT/stick_clean.csv"
same deadzone-gen-deterministic "$OUT/stick_clean.csv" "$F/stick_clean.csv"
expect 0 gyro-gen dev-gyro gen --seed 1 --seconds 6 --out "$OUT/gyro_trace.csv"
same gyro-gen-deterministic "$OUT/gyro_trace.csv" "$F/gyro_trace.csv"
expect 0 touch-gen dev-touch-gestures gen --seed 1 --per-class 20 --out "$OUT/touch_stream.csv"
same touch-gen-deterministic "$OUT/touch_stream.csv" "$F/touch_stream.csv"
expect 0 latency-gen dev-input-latency gen --models "$F/latency_models.toml" --name console-60-vsync --seed 1 --out "$OUT/latency_log.csv"
same latency-gen-deterministic "$OUT/latency_log.csv" "$F/latency_log.csv"
expect 0 comfort-gen dev-vr-comfort gen --seed 1 --style gentle --out "$OUT/camera_gentle.csv"
same comfort-gen-deterministic "$OUT/camera_gentle.csv" "$F/camera_gentle.csv"

echo "== dev-deadzone"
expect 0 deadzone-pass dev-deadzone analyze -i "$F/stick_clean.csv" --ascii --svg "$OUT/deadzone.svg"
expect 1 deadzone-drift-fail dev-deadzone analyze -i "$F/stick_drifty.csv"
expect 0 deadzone-drift-fixed dev-deadzone analyze -i "$F/stick_drifty.csv" --inner 0.3
expect 1 deadzone-radial-jump-fail dev-deadzone analyze -i "$F/stick_clean.csv" --shape radial
expect 0 deadzone-compare dev-deadzone --json compare -i "$F/stick_clean.csv"
expect 2 deadzone-bad-params dev-deadzone analyze -i "$F/stick_clean.csv" --inner 0.9 --outer 0.5
expect 2 deadzone-missing-file dev-deadzone analyze -i "$F/nope.csv"

echo "== dev-gyro"
expect 0 gyro-bench-pass dev-gyro bench -i "$F/gyro_trace.csv" --out "$OUT/gyro_filtered.csv"
expect 1 gyro-bench-raw-fail dev-gyro bench -i "$F/gyro_trace.csv" --filter none
expect 1 gyro-bench-lowpass-lag-fail dev-gyro bench -i "$F/gyro_trace.csv" --filter low-pass --cutoff 3
expect 0 gyro-tune-pass dev-gyro --json tune -i "$F/gyro_trace.csv"
expect 1 gyro-tune-noisy-fail dev-gyro tune -i "$F/gyro_noisy.csv" --max-jitter 0.3

echo "== dev-haptics"
expect 0 haptics-render dev-haptics render -p "$F/haptic_impact.toml" -o "$OUT/impact_wave.csv"
expect 0 haptics-check-pass dev-haptics check -p "$F/haptic_impact.toml" --platforms "$F/haptic_platforms.toml"
expect 1 haptics-check-fail dev-haptics --json check -p "$F/haptic_overload.toml" --platforms "$F/haptic_platforms.toml"
expect 0 haptics-reduce-pass dev-haptics reduce -p "$F/haptic_impact.toml" --platforms "$F/haptic_platforms.toml" -o "$OUT/impact_reduced.toml"
expect 1 haptics-reduce-still-fail dev-haptics reduce -p "$F/haptic_overload.toml" --platforms "$F/haptic_platforms.toml"
expect 2 haptics-unknown-platform dev-haptics check -p "$F/haptic_impact.toml" --platforms "$F/haptic_platforms.toml" --platform nope

echo "== dev-touch-gestures"
expect 0 gestures-eval-pass dev-touch-gestures eval -i "$F/touch_stream.csv" --thresholds "$F/gesture_thresholds.toml"
expect 1 gestures-eval-fail dev-touch-gestures eval -i "$F/touch_stream.csv" --thresholds "$F/gesture_thresholds_bad.toml"
expect 0 gestures-tune-recovers dev-touch-gestures tune -i "$F/touch_stream.csv" --thresholds "$F/gesture_thresholds_bad.toml" -o "$OUT/gesture_tuned.toml"
expect 0 gestures-eval-tuned dev-touch-gestures eval -i "$F/touch_stream.csv" --thresholds "$OUT/gesture_tuned.toml" --min-accuracy 0.95

echo "== dev-input-latency"
expect 0 latency-model-pass dev-input-latency model -m "$F/latency_models.toml" --histogram
expect 1 latency-model-fail dev-input-latency model -m "$F/latency_models_bad.toml"
expect 0 latency-analyze-pass dev-input-latency --json analyze -i "$F/latency_log.csv" --budget-ms 100
expect 1 latency-analyze-fail dev-input-latency analyze -i "$F/latency_log.csv" --budget-ms 60

echo "== dev-vr-comfort"
expect 0 comfort-gentle-pass dev-vr-comfort analyze -i "$F/camera_gentle.csv" --profile "$F/comfort_profile.toml"
expect 1 comfort-harsh-fail dev-vr-comfort analyze -i "$F/camera_harsh.csv" --profile "$F/comfort_profile.toml"

echo "== dev-xr-guardian"
expect 0 guardian-pass dev-xr-guardian check -c "$F/guardian_level.toml" --ascii --svg "$OUT/guardian.svg"
expect 1 guardian-strict-fail dev-xr-guardian check -c "$F/guardian_level.toml" --strict
expect 1 guardian-fail dev-xr-guardian --json check -c "$F/guardian_level_bad.toml"

echo "== dev-mobile-thermal"
expect 0 thermal-pass dev-mobile-thermal plan -p "$F/thermal_plan.toml"
expect 1 thermal-fail dev-mobile-thermal plan -p "$F/thermal_plan_bad.toml"
expect 1 thermal-hot-day-fail dev-mobile-thermal plan -p "$F/thermal_plan.toml" --ambient 38

echo "== dev-safe-area"
expect 0 safe-area-pass dev-safe-area check -l "$F/safe_layout.toml" -d "$F/safe_devices.toml" --ascii
expect 1 safe-area-fail dev-safe-area --json check -l "$F/safe_layout_bad.toml" -d "$F/safe_devices.toml"

echo "== dev-remap"
expect 0 remap-pass dev-remap check -c "$F/remap.toml" --strict
expect 1 remap-fail dev-remap check -c "$F/remap_bad.toml"
expect 0 remap-glyphs dev-remap glyphs -c "$F/remap.toml" --format csv -o "$OUT/glyphs.csv"

echo "== usage errors"
expect 2 usage-no-subcommand dev-remap
expect 2 usage-bad-flag dev-gyro bench --bogus

total=$((passed + failed))
echo "$passed checks passed ($failed failed of $total)"
[[ "$failed" -eq 0 ]]
