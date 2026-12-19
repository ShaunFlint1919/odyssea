#!/usr/bin/env bash
# Benchmark the heavy gdt-animation tools on large synthetic workloads.
#
# Usage: scripts/bench.sh [RUNS] [WORK_DIR] [BIN_DIR] [OUT_DIR]
#   RUNS      runs per workload; the median wall-clock time is reported (default 5)
#   WORK_DIR  where the synthetic inputs live / are generated (default $TMPDIR/gdt-anim-bench)
#   BIN_DIR   directory with the anim-* binaries (default: build with --profile bench-fast)
#   OUT_DIR   where outputs and stdout logs go, for byte-for-byte comparison
#             between builds (default WORK_DIR/out)
#
# Inputs: a 60000-frame walk (anim-bvh synth), a 30000-frame sliding walk,
# a 2000-sample 2D blend space and a 12-joint IK chain file (made by an
# inline Python generator, no third-party modules).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNS="${1:-5}"
WORK="${2:-${TMPDIR:-/tmp}/gdt-anim-bench}"
BIN="${3:-}"
OUT="${4:-$WORK/out}"

if [[ -z "$BIN" ]]; then
  (cd "$ROOT" && cargo build --quiet --profile bench-fast)
  TARGET="$(cd "$ROOT" && cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
  BIN="$TARGET/bench-fast"
fi
mkdir -p "$WORK" "$OUT"

if [[ ! -f "$WORK/blend2000.json" ]]; then
  echo "generating workloads in $WORK ..."
  "$BIN/anim-bvh" synth -o "$WORK/long.bvh" --frames 60000 --noise 1.5 --seed 3 >/dev/null
  "$BIN/anim-bvh" synth -o "$WORK/slide.bvh" --frames 30000 --slide-speed 20 --seed 4 >/dev/null
  python3 -I - "$WORK" <<'PY'
import json, math, random, sys
W = sys.argv[1]
rng = random.Random(11)
samples = [{"clip": f"c{i}", "pos": [rng.uniform(-1, 1), rng.uniform(-1, 1)]} for i in range(2000)]
# Corners so most of the grid is covered; a hole-free hull.
for i, (x, y) in enumerate([(-1, -1), (1, -1), (1, 1), (-1, 1)]):
    samples.append({"clip": f"corner{i}", "pos": [x, y]})
json.dump({"name": "big", "axes": [{"name": "x", "min": -1.1, "max": 1.1},
           {"name": "y", "min": -1.1, "max": 1.1}], "samples": samples},
          open(f"{W}/blend2000.json", "w"))
chains = []
for c in range(6):
    n = 4 + 2 * c
    joints = [[0.0, 10.0 * k, 0.0] for k in range(n)]
    limits = [None] + [60.0 + 10 * c] * (n - 2) + [None]
    chains.append({"name": f"chain{n}", "joints": joints,
                   "target": [5.0 * n, 4.0 * n, 2.0 * n], "limits_deg": limits})
json.dump({"tolerance": 0.001, "max_iterations": 100, "chains": chains},
          open(f"{W}/chains.json", "w"))
PY
fi

bench() {
  local name="$1"
  shift
  local times=()
  for ((i = 0; i < RUNS; i++)); do
    local t0 t1
    t0=$(date +%s.%N)
    "$@" >"$OUT/$name.stdout" 2>&1 || true
    t1=$(date +%s.%N)
    sed -i "s|$OUT|<OUT>|g" "$OUT/$name.stdout"
    times+=("$(echo "$t1 - $t0" | bc)")
  done
  local med
  med=$(printf '%s\n' "${times[@]}" | sort -n | sed -n "$(((RUNS + 1) / 2))p")
  printf '%-28s median %8.3fs  (runs: %s)\n' "$name" "$med" "${times[*]}"
}

W="$WORK"
bench bvh-synth-60k       "$BIN/anim-bvh" synth -o "$OUT/synth.bvh" --frames 60000 --noise 1.5 --seed 3
bench bvh-info-60k        "$BIN/anim-bvh" info "$W/long.bvh" --ranges --json
bench bvh-validate-60k    "$BIN/anim-bvh" validate "$W/long.bvh" --json
bench bvh-convert-60k     "$BIN/anim-bvh" convert "$W/long.bvh" -o "$OUT/long.json"
bench bvh-validate-json   "$BIN/anim-bvh" validate "$OUT/long.json"
bench compress-60k        "$BIN/anim-compress" compress "$W/long.bvh" --max-error 0.5 -o "$OUT/long.anim.json" --json
bench compress-60k-tight  "$BIN/anim-compress" compress "$W/long.bvh" --max-error 0.02 --bits 8 --max-bits 16 --json
bench decompress-60k      "$BIN/anim-compress" decompress "$OUT/long.anim.json" -o "$OUT/long_back.bvh"
bench root-motion-30k     "$BIN/anim-root-motion" "$W/slide.bvh" --rotation --curve-out "$OUT/curve.json" --in-place-out "$OUT/inplace.bvh" --json
bench ik-bench-fixture    "$BIN/anim-ik" bench "$ROOT/fixtures/arm_ik.json" --samples 20000 --seed 3 --json
bench ik-bench-chains     "$BIN/anim-ik" bench "$W/chains.json" --samples 4000 --seed 5 --json
bench ik-solve-chains     "$BIN/anim-ik" solve "$W/chains.json" -o "$OUT/chains_solved.json" --json
bench blendspace-2000     "$BIN/anim-blendspace" "$W/blend2000.json" --resolution 200 --grid-out "$OUT/grid.json" --json
