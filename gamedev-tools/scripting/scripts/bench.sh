#!/usr/bin/env bash
# Benchmark the scr VM and formula evaluator: builds scr-bench with the
# bench-fast profile, runs it RUNS times (default 5) back to back and prints
# the median ns/op of every benchmark (each run already reports best-of-5).
# Usage: scripts/bench.sh [RUNS] [extra scr-bench args...]
set -euo pipefail
cd "$(dirname "$0")/.."
RUNS=${1:-5}
shift || true
cargo build --profile bench-fast --bin scr-bench >/dev/null
TARGET_DIR=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
BIN="$TARGET_DIR/bench-fast/scr-bench"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
for i in $(seq 1 "$RUNS"); do
  "$BIN" --runs 5 --json "$@" >"$TMP/run$i.json"
done
python3 - "$TMP" "$RUNS" <<'PY'
import json, statistics, sys
tmp, runs = sys.argv[1], int(sys.argv[2])
rows = {}
for i in range(1, runs + 1):
    for b in json.load(open(f"{tmp}/run{i}.json"))["benchmarks"]:
        rows.setdefault(b["name"], []).append(b)
print(f"{'benchmark':<26} {'ops':>12} {'median ns/op':>13} {'min':>8} {'max':>8}  result")
for name, bs in rows.items():
    ns = [b["ns_per_op"] for b in bs]
    print(f"{name:<26} {bs[0]['ops']:>12} {statistics.median(ns):>13.2f} {min(ns):>8.2f} {max(ns):>8.2f}  {bs[0]['result']}")
PY
