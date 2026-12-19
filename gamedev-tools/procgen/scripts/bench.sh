#!/usr/bin/env bash
# Benchmark the optimized pcg-* hot paths on heavy workloads.
# Builds with the shared `bench-fast` profile and prints the median wall time
# of RUNS back-to-back runs per workload (default 5).
# Usage: scripts/bench.sh [RUNS]
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
RUNS="${1:-5}"
FX="$ROOT/fixtures"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cargo build --quiet --profile bench-fast --bins
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
B="$TARGET_DIR/bench-fast"

# 6000-word syllable corpus (seeded awk, so it is the same every run).
awk 'BEGIN {
  srand(5);
  split("v t k m s dr br c th el al or gr l n r z f h qu", on, " ");
  split("a e i o u ae ia ou y", nu, " ");
  split("l r n v s th nd rk m d x sh", co, " ");
  while (n < 6000) {
    w = ""; k = 2 + int(rand() * 3);
    for (i = 0; i < k; i++) w = w on[1 + int(rand() * 20)] nu[1 + int(rand() * 9)] co[1 + int(rand() * 12)];
    if (!(w in seen)) { seen[w] = 1; n++; print w }
  }
}' >"$WORK/corpus.txt"
"$B/pcg-grammar" gen "$FX/tavern_grammar.json" -n 200000 --json --out "$WORK/rumours.jsonl"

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
  printf '%-52s %8ss\n' "$label" "$(median "$@")"
}

echo "median of $RUNS runs (bench-fast profile)"
bench "pcg-names 2000 names, --min-distance 0.25, 6k corpus" "$B/pcg-names" "$WORK/corpus.txt" -n 2000 --order 3 --seed 3 --max-len 20 --min-distance 0.25 --max-attempts 5000000 --json --out "$WORK/n.json"
bench "pcg-names 50000 names, 6k corpus" "$B/pcg-names" "$WORK/corpus.txt" -n 50000 --order 3 --seed 3 --max-len 20 --max-attempts 5000000 --json --out "$WORK/n.json"
bench "pcg-puzzle-gen 128x128 d0.45, 600 repairs" "$B/pcg-puzzle-gen" gen --width 128 --height 128 --density 0.45 --max-fixes 600 --json
bench "pcg-lsystem plant x9 (392k segments) svg+obj" "$B/pcg-lsystem" --preset plant --iterations 9 --max-len 100000000 --svg "$WORK/p.svg" --obj "$WORK/p.obj"
bench "pcg-variety 200k JSONL records" "$B/pcg-variety" "$WORK/rumours.jsonl" --field text --json
