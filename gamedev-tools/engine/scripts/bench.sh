#!/usr/bin/env bash
# Benchmark every engine tool with the bench-fast profile. Each tool runs
# RUNS times (default 5) back to back; the table shows the median over runs
# of each case's median ns/op. Every run still performs the tools' own
# cross-implementation equality checks (a failing check aborts the script).
# Usage: scripts/bench.sh [RUNS] [TOOL_FILTER]
set -euo pipefail
cd "$(dirname "$0")/.."
RUNS=${1:-5}
FILTER=${2:-}
cargo build --profile bench-fast --bins >/dev/null
TARGET_DIR=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
B="$TARGET_DIR/bench-fast"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
declare -a CASES=(
  "eng-ecs-bench --n 100000"
  "eng-alloc-bench --n 100000"
  "eng-spatial --n 50000 --queries 5000 --rays 5000 --cell 16 --skip-brute"
  "eng-math-bench --n 1000000"
  "eng-serialize --input fixtures/game_state.json"
  "eng-event-bus --n 2000000 --capacity 4096"
  "eng-string-intern --input fixtures/asset_names.txt"
)
for c in "${CASES[@]}"; do
  tool=${c%% *}
  [[ -n "$FILTER" && "$tool" != *"$FILTER"* ]] && continue
  for i in $(seq 1 "$RUNS"); do
    # shellcheck disable=SC2086
    "$B/"$c --json >"$TMP/$tool.$i.json"
  done
done
python3 - "$TMP" "$RUNS" <<'PY'
import glob, json, os, statistics, sys
tmp, runs = sys.argv[1], int(sys.argv[2])
tools = sorted({os.path.basename(p).split(".")[0] for p in glob.glob(f"{tmp}/*.json")})
print(f"{'case':<46} {'median ns/op':>13} {'min':>10} {'max':>10}")
for t in tools:
    rows = {}
    for i in range(1, runs + 1):
        rep = json.load(open(f"{tmp}/{t}.{i}.json"))
        assert rep.get("ok", True), f"{t}: checks failed"
        for b in rep["benches"]:
            rows.setdefault(b["name"], []).append(b["median_ns_per_op"])
    print(f"== {t}")
    for name, v in rows.items():
        print(f"  {name:<44} {statistics.median(v):>13.3f} {min(v):>10.3f} {max(v):>10.3f}")
PY
