#!/usr/bin/env bash
# Monte Carlo benchmarks for esp-seeding and esp-ladder (bench-fast profile).
# A/B against older binaries: BASE_BIN=/path/to/old/bench-fast scripts/bench.sh
# Outputs of both binaries must be byte-identical; the script diffs them.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/out/bench"
mkdir -p "$OUT"
RUNS="${RUNS:-3}"

cargo build --quiet --profile bench-fast --bin esp-seeding --bin esp-ladder
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
NEW="${TARGET_DIR:-$ROOT/target}/bench-fast"
BASE="${BASE_BIN:-}"

# 64-team field (generated, deterministic).
FIELD="$OUT/field64.json"
{
  echo '{"best_of": 3, "final_best_of": 5, "protected": 8, "teams": ['
  for i in $(seq 0 63); do
    sep=","; [[ $i -eq 63 ]] && sep=""
    printf '  {"name": "Squad %02d", "rating": %d}%s\n' "$i" $((2100 - i * 7 - (i * 37) % 11)) "$sep"
  done
  echo ']}'
} >"$FIELD"

cases=(
  "seed64|esp-seeding $FIELD --methods standard,random,protected --trials 200000 --seed 3 --json"
  "seed20|esp-seeding fixtures/seeding_field.json --methods standard,random,protected,given --trials 500000 --seed 5 --json"
  "ladder50k|esp-ladder fixtures/ladder_season.toml --players 50000 --days 200 --replicas 8 --seed 2 --json"
  "ladder32r|esp-ladder fixtures/ladder_season.toml --players 5000 --days 60 --replicas 32 --seed 4 --json"
)

# median wall time (seconds) of $RUNS runs of "<bin-dir> <cmd>"; output saved once.
time_case() {
  local dir="$1" cmd="$2" save="$3" times=()
  for _ in $(seq "$RUNS"); do
    local t0 t1
    t0=$(date +%s.%N)
    # shellcheck disable=SC2086
    "$dir"/$cmd >"$save"
    t1=$(date +%s.%N)
    times+=("$(echo "$t1 - $t0" | bc)")
  done
  printf '%s\n' "${times[@]}" | sort -n | sed -n "$(((RUNS + 1) / 2))p"
}

printf '%-10s %10s %10s %8s  %s\n' case base new speedup identical
for c in "${cases[@]}"; do
  name="${c%%|*}"
  cmd="${c#*|}"
  new_t=$(time_case "$NEW" "$cmd" "$OUT/$name.new")
  if [[ -n "$BASE" ]]; then
    base_t=$(time_case "$BASE" "$cmd" "$OUT/$name.base")
    same=no
    cmp -s "$OUT/$name.base" "$OUT/$name.new" && same=yes
    printf '%-10s %9.2fs %9.2fs %7.2fx  %s\n' "$name" "$base_t" "$new_t" "$(echo "$base_t / $new_t" | bc -l)" "$same"
  else
    printf '%-10s %10s %9.2fs %8s  %s\n' "$name" - "$new_t" - -
  fi
done
