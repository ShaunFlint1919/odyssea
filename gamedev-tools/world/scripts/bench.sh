#!/usr/bin/env bash
# Benchmark the heavy world-* workloads (median wall time of N runs per workload).
# Usage: scripts/bench.sh [runs]        (default 5 runs)
#   BIN=/path/to/bin/dir scripts/bench.sh   to time another build (e.g. a saved baseline);
#   add SKIP_SLOW=1 to skip workloads that are impractically slow on old builds.
# Builds with the `bench-fast` profile unless BIN is given. Outputs go to a temp dir.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${1:-5}"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  BIN="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/bench-fast"
fi
FX="$ROOT/fixtures"
BX="$ROOT/scripts/bench"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

median() { sort -n | awk '{a[NR]=$1} END{print a[int((NR+1)/2)]}'; }

# bench <label> <command...>
bench() {
  local label="$1"
  shift
  local times=()
  for _ in $(seq "$RUNS"); do
    local s e
    s=$(date +%s%N)
    "$@" >/dev/null 2>&1 || true
    e=$(date +%s%N)
    times+=("$(( (e - s) / 1000000 ))")
  done
  printf '%-34s %8s ms\n' "$label" "$(printf '%s\n' "${times[@]}" | median)"
}

# Heightmap shared by the scatter and roads workloads.
"$BIN/world-terrain" --width 1024 --height 1024 --seed 42 --droplets 0 --out "$TMP/h.png" >/dev/null

bench "terrain 1024^2, 200k droplets" "$BIN/world-terrain" --width 1024 --height 1024 --seed 42 --droplets 200000 --out "$TMP/t.png" --preview "$TMP/tp.png"
bench "terrain 1024^2, thermal only" "$BIN/world-terrain" --width 1024 --height 1024 --seed 42 --droplets 0 --thermal-iters 20 --out "$TMP/t2.png"
bench "wfc coast 200x100" "$BIN/world-wfc" "$FX/wfc_coast.toml" --width 200 --height 100 --seed 3 --ascii "$TMP/w.txt"
# The pre-optimisation solver was quadratic; set SKIP_SLOW=1 when timing such a build.
[[ -n "${SKIP_SLOW:-}" ]] || bench "wfc coast 1000x1000" "$BIN/world-wfc" "$FX/wfc_coast.toml" --width 1000 --height 1000 --seed 3 --ascii "$TMP/w2.txt"
bench "scatter 1024m, ~57k instances" "$BIN/world-scatter" "$BX/scatter_big.toml" --heightmap "$TMP/h.png" --vertical-scale 12 --seed 3 -o "$TMP/s.json"
bench "roads 1024^2, 40 towns" "$BIN/world-roads" --size 1024 --seed 2 --towns 40 --spacing 60 --river-threshold 400 --out-json "$TMP/r.json" --preview "$TMP/r.png"
bench "reach 706k states" "$BIN/world-reach" "$BX/reach_big.json" --json
