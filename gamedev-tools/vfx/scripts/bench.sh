#!/usr/bin/env bash
# Wall-clock benchmark of the heavy vfx tools (bench-fast profile). Each case
# runs RUNS times (default 5) back to back; prints median/min/max ms.
# Usage: scripts/bench.sh [RUNS] [BIN_DIR]   (BIN_DIR lets you time another build)
set -euo pipefail
cd "$(dirname "$0")/.."
RUNS=${1:-5}
if [[ -n "${2:-}" ]]; then
  B=$2
else
  cargo build --profile bench-fast --bins >/dev/null
  TARGET_DIR=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
  B="$TARGET_DIR/bench-fast"
fi
FX=fixtures
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
NOISE4=(--size 512 --channel perlin:4:5:0.5 --channel worley:6:3 --channel '!cells:3' --channel value:8:4)
declare -a NAMES=(
  "overdraw storm_overdraw (180 frames)"
  "overdraw campfire"
  "particles storm_overdraw"
  "particles campfire"
  "noise-tex 512 x4 channels"
  "noise-tex 512 worley:8:4"
)
run_case() {
  case $1 in
    0) "$B/vfx-overdraw" $FX/storm_overdraw.toml ;;
    1) "$B/vfx-overdraw" $FX/campfire.toml ;;
    2) "$B/vfx-particles" $FX/storm_overdraw.toml --seed 7 ;;
    3) "$B/vfx-particles" $FX/campfire.toml --seed 7 ;;
    4) "$B/vfx-noise-tex" "${NOISE4[@]}" --out "$TMP/n4.png" ;;
    5) "$B/vfx-noise-tex" --size 512 --channel worley:8:4 --out "$TMP/w.png" ;;
  esac
}
printf '%-40s %10s %8s %8s\n' case "median ms" min max
for c in "${!NAMES[@]}"; do
  ts=()
  for _ in $(seq 1 "$RUNS"); do
    s=$(date +%s%N)
    run_case "$c" >/dev/null 2>&1 || true
    ts+=($((($(date +%s%N) - s) / 1000)))
  done
  sorted=$(printf '%s\n' "${ts[@]}" | sort -n)
  med=$(echo "$sorted" | sed -n "$(((RUNS + 1) / 2))p")
  printf '%-40s %10.1f %8.1f %8.1f\n' "${NAMES[$c]}" "$(echo "$med/1000" | bc -l)" \
    "$(echo "$(echo "$sorted" | head -1)/1000" | bc -l)" "$(echo "$(echo "$sorted" | tail -1)/1000" | bc -l)"
done
