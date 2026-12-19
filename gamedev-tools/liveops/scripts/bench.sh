#!/usr/bin/env bash
# Benchmark the heavy ops-* workloads (median wall time of N runs per workload).
# Usage: scripts/bench.sh [runs]        (default 5 runs)
#   BIN=/path/to/bin/dir scripts/bench.sh   to time another build (e.g. a saved baseline).
# Builds with the `bench-fast` profile unless BIN is given. Inputs are generated into a
# temp dir (the event stream by the binary under test's own generator).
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
  printf '%-36s %8s ms\n' "$label" "$(printf '%s\n' "${times[@]}" | median)"
}

# Inputs: a 1.16M-event stream (20k users x 60 days), a 200k-row revenue CSV, a
# 300k-player leaderboard.
"$BIN/ops-events" gen --users 20000 --days 60 --seed 7 --out "$TMP/ev.jsonl" 2>/dev/null
awk 'BEGIN{srand(3); print "variant,revenue_usd"; for(i=0;i<200000;i++){v=(i%2==0)?"control":"treatment"; m=(v=="control")?4.0:4.4; x=(rand()<0.9)?0:-m*log(1-rand()); printf "%s,%.2f\n", v, x}}' >"$TMP/ab.csv"
"$BIN/ops-leaderboard" gen --players 300000 --cheaters 300 --seed 5 --out "$TMP/lb.csv" >/dev/null 2>&1

bench "events gen 20k users x 60 days" "$BIN/ops-events" gen --users 20000 --days 60 --seed 7 --out "$TMP/g.jsonl"
bench "events validate 1.16M events" "$BIN/ops-events" validate --schema "$FX/events_schema.toml" "$TMP/ev.jsonl" --json
bench "funnel 1.16M events" "$BIN/ops-funnel" "$TMP/ev.jsonl" --steps install,tutorial_complete,store_open,purchase
bench "retention 1.16M events" "$BIN/ops-retention" "$TMP/ev.jsonl" --days 1,7,30
bench "economy 12k players x 365 days" "$BIN/ops-economy" "$BX/economy_big.toml" --seed 3
bench "loot deep pity, 200k MC trials" "$BIN/ops-loot" "$BX/loot_deep.toml" --trials 200000
bench "loot banner, 2M MC trials" "$BIN/ops-loot" "$FX/loot_ok.toml" --trials 2000000
bench "abtest welch 200k rows (bootstrap)" "$BIN/ops-abtest" welch "$TMP/ab.csv"
bench "abtest peek 50 looks, 200k sims" "$BIN/ops-abtest" peek --looks 50 --p-values 0.3,0.04 --sims 200000
bench "leaderboard scan 300k" "$BIN/ops-leaderboard" scan "$TMP/lb.csv" --json
