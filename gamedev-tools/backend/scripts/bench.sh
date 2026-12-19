#!/usr/bin/env bash
# Reproduce BENCHMARKS.md: hot-path benchmarks in the bench-fast profile
# (release opts, thin LTO). Output goes to out/bench/.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet --profile bench-fast --bins
BIN="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/bench-fast"
OUT="$ROOT/out/bench"
mkdir -p "$OUT"
"$BIN/be-leaderboard" bench --players 100000 --ops 500000 | tee "$OUT/leaderboard_100k.txt"
"$BIN/be-leaderboard" bench --players 1000000 --ops 1000000 --engines skip-list,treap | tee "$OUT/leaderboard_1m.txt"
"$BIN/be-inventory" bench --players 20000 --ops 500000 --iters 3 | tee "$OUT/inventory.txt"
"$BIN/be-shard" bench --shards 64 --vnodes 160 --lookups 5000000 | tee "$OUT/shard_lookup.txt"
start=$(date +%s.%N)
"$BIN/be-shard" analyze --keys 2000000 --strategy ring,jump,rendezvous,modulo,range --json > "$OUT/shard_analyze_2m.json" || true
end=$(date +%s.%N)
echo "shard analyze 2M keys x 5 strategies: $(python3 -c "print(round($end - $start, 3))") s" | tee "$OUT/shard_analyze_time.txt"
