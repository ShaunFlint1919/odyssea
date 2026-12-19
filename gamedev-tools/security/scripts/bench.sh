#!/usr/bin/env bash
# Benchmark the optimized sec-* hot paths on heavy generated workloads.
# Builds with the shared `bench-fast` profile and prints the median wall time
# of RUNS back-to-back runs per workload (default 5). Needs ~1 GB of temp space.
# Usage: scripts/bench.sh [RUNS]
set -euo pipefail

cd "$(dirname "$0")/.."
RUNS="${1:-5}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cargo build --quiet --profile bench-fast --bins
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
B="$TARGET_DIR/bench-fast"

echo "generating workloads in $WORK ..."
# ~230 MB asset tree: 3000 small files (0.5-20 KB) + 150 paks (0.8-1.8 MB).
RANDOM=1
for i in $(seq 0 2999); do
  d="$WORK/data/pack$((i % 20))/sub$((i % 7))"
  mkdir -p "$d"
  head -c $((500 + RANDOM % 19500)) /dev/urandom >"$d/small$i.bin"
done
for i in $(seq 0 149); do
  d="$WORK/data/big$((i % 5))"
  mkdir -p "$d"
  head -c $((800000 + (RANDOM * 31) % 1000000)) /dev/urandom >"$d/asset$i.pak"
done
"$B/sec-save-sign" keygen --seed 42 --out "$WORK/k.key" >/dev/null
"$B/sec-integrity" manifest "$WORK/data" --key "$WORK/k.key" --out "$WORK/man.json" >/dev/null
"$B/sec-rate-limit" gen --seed 1 --legit 600 --abusers stuffer,spammer,scraper,flooder --secs 1200 --out "$WORK/req.json" >/dev/null
"$B/sec-collusion" gen --seed 1 --players 3000 --duels 300000 --ffa 30000 --cheats --out "$WORK/matches.json" >/dev/null
"$B/sec-economy-audit" gen --seed 1 --accounts 3000 --txs 1000000 --exploits dupe,mint,ring,overdraft --out "$WORK/ledger.json" >/dev/null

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
bench "sec-integrity manifest 230 MB / 3150 files" "$B/sec-integrity" manifest "$WORK/data" --key "$WORK/k.key" --out "$WORK/m2.json"
RAYON_NUM_THREADS=1 bench "sec-integrity manifest, 1 thread" "$B/sec-integrity" manifest "$WORK/data" --key "$WORK/k.key" --out "$WORK/m2.json"
bench "sec-integrity verify 230 MB" "$B/sec-integrity" verify "$WORK/data" --manifest "$WORK/man.json" --key "$WORK/k.key"
bench "sec-rate-limit tune (4.7M requests, 110 limits)" "$B/sec-rate-limit" tune "$WORK/req.json" --out "$WORK/tuned.toml"
bench "sec-rate-limit simulate (4.7M requests)" "$B/sec-rate-limit" simulate "$WORK/req.json" --json
bench "sec-collusion detect (330k matches)" "$B/sec-collusion" detect "$WORK/matches.json" --json
bench "sec-economy-audit audit (1M txs)" "$B/sec-economy-audit" audit "$WORK/ledger.json" --json
