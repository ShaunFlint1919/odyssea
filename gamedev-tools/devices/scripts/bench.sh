#!/usr/bin/env bash
# Benchmark the optimized dev-* hot paths on heavy generated workloads.
# Builds with the shared `bench-fast` profile and prints the median wall time
# of RUNS back-to-back runs per workload (default 5).
# Usage: scripts/bench.sh [RUNS]
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
RUNS="${1:-5}"
F="$ROOT/fixtures"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cargo build --quiet --profile bench-fast --bins
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
B="$TARGET_DIR/bench-fast"

"$B/dev-deadzone" gen --seed 1 --samples 400000 --out "$WORK/stick.csv" >/dev/null 2>&1
"$B/dev-gyro" gen --seed 1 --seconds 120 --out "$WORK/gyro.csv" >/dev/null 2>&1
"$B/dev-touch-gestures" gen --seed 1 --per-class 400 --out "$WORK/touch.csv" >/dev/null 2>&1
"$B/dev-input-latency" gen --models "$F/latency_models.toml" --name console-60-vsync --count 500000 --seed 1 --out "$WORK/lat.csv" >/dev/null 2>&1
"$B/dev-vr-comfort" gen --seed 1 --style harsh --seconds 3000 --out "$WORK/cam.csv" >/dev/null 2>&1

median() {
  local ts=() s e
  for _ in $(seq "$RUNS"); do
    s=$(date +%s.%N)
    "$@" >/dev/null 2>&1 || true
    e=$(date +%s.%N)
    ts+=("$(echo "$e - $s" | bc)")
  done
  printf '%s\n' "${ts[@]}" | sort -n | awk '{a[NR]=$1} END{printf "%.3f", a[int((NR+1)/2)]}'
}

bench() {
  local label="$1"
  shift
  printf '%-50s %8ss\n' "$label" "$(median "$@")"
}

echo "median of $RUNS runs (bench-fast profile)"
bench "dev-gyro tune (60k samples, 180 configs)" "$B/dev-gyro" --json tune -i "$WORK/gyro.csv"
bench "dev-touch-gestures tune (400 per class, 432-point grid)" "$B/dev-touch-gestures" tune -i "$WORK/touch.csv" --thresholds "$F/gesture_thresholds_bad.toml" -o "$WORK/tuned.toml"
bench "dev-touch-gestures eval (400 per class)" "$B/dev-touch-gestures" eval -i "$WORK/touch.csv" --thresholds "$F/gesture_thresholds.toml"
bench "dev-deadzone analyze (400k samples)" "$B/dev-deadzone" analyze -i "$WORK/stick.csv"
bench "dev-deadzone compare (400k samples)" "$B/dev-deadzone" --json compare -i "$WORK/stick.csv"
bench "dev-input-latency analyze (500k rows)" "$B/dev-input-latency" --json analyze -i "$WORK/lat.csv" --budget-ms 100
bench "dev-input-latency model (1M samples/model)" "$B/dev-input-latency" model -m "$F/latency_models.toml" --samples 1000000 --histogram
bench "dev-vr-comfort analyze (270k frames)" "$B/dev-vr-comfort" analyze -i "$WORK/cam.csv" --profile "$F/comfort_profile.toml"
