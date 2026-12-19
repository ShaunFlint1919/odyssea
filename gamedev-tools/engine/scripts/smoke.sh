#!/usr/bin/env bash
# Smoke test: builds the workspace, runs every eng-* tool on small inputs and
# asserts exit codes for passing and failing cases. Outputs go to out/.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
OUT="$ROOT/out"
mkdir -p "$OUT"

PROFILE="${PROFILE:-dev}"
cargo build --quiet --profile "$PROFILE"
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
if [[ "$PROFILE" == "dev" ]]; then BIN="$TARGET_DIR/debug"; else BIN="$TARGET_DIR/$PROFILE"; fi

PASS=0
FAIL=0
QUICK=(--iters 3 --warmup 1)

# expect <exit-code> <name> <command...>: runs the command, stdout -> out/<name>.out
expect() {
  local want="$1" name="$2"
  shift 2
  local got=0
  "$@" >"$OUT/$name.out" 2>"$OUT/$name.err" || got=$?
  if [[ "$got" == "$want" ]]; then
    PASS=$((PASS + 1))
    echo "ok   [$got] $name"
  else
    FAIL=$((FAIL + 1))
    echo "FAIL [$got, wanted $want] $name: $*"
    sed 's/^/     | /' "$OUT/$name.err" | head -5
  fi
}

# assert_file <name> <path> <pattern>: file exists and contains pattern
assert_file() {
  if [[ -s "$2" ]] && grep -q -- "$3" "$2"; then
    PASS=$((PASS + 1))
    echo "ok   [file] $1"
  else
    FAIL=$((FAIL + 1))
    echo "FAIL [file] $1: $2 missing or lacks '$3'"
  fi
}

F=fixtures
H=fixtures/hotreload

# --- --help works for every tool
for t in eng-ecs-bench eng-alloc-bench eng-jobs eng-frame-profile eng-spatial \
         eng-math-bench eng-serialize eng-hotreload eng-event-bus eng-string-intern; do
  expect 0 "help-$t" "$BIN/$t" --help
done

# --- eng-ecs-bench
expect 0 ecs-pass       "$BIN/eng-ecs-bench" --n 5000 "${QUICK[@]}" --json
assert_file ecs-json "$OUT/ecs-pass.out" '"ok": true'
expect 1 ecs-gate       "$BIN/eng-ecs-bench" --n 2000 "${QUICK[@]}" --max-ns-per-op 0.001
expect 2 ecs-badarg     "$BIN/eng-ecs-bench" --n 0

# --- eng-alloc-bench
expect 0 alloc-pass     "$BIN/eng-alloc-bench" --n 5000 "${QUICK[@]}" --json
assert_file alloc-stale "$OUT/alloc-pass.out" 'stale-handle-rejected'
expect 1 alloc-gate     "$BIN/eng-alloc-bench" --n 2000 "${QUICK[@]}" --max-ns-per-op 0.001

# --- eng-jobs
expect 0 jobs-fixture   "$BIN/eng-jobs" --graph $F/frame_graph.toml "${QUICK[@]}" --json
assert_file jobs-cp "$OUT/jobs-fixture.out" '"critical_path_units": 1850'
expect 0 jobs-random    "$BIN/eng-jobs" --n 300 --threads 2 "${QUICK[@]}"
expect 1 jobs-cycle     "$BIN/eng-jobs" --graph $F/cyclic_graph.toml
expect 1 jobs-speedup   "$BIN/eng-jobs" --n 200 --threads 2 "${QUICK[@]}" --min-speedup 1000
expect 2 jobs-missing   "$BIN/eng-jobs" --graph $F/does_not_exist.toml

# --- eng-frame-profile
expect 0 prof-fixture   "$BIN/eng-frame-profile" --trace $F/trace_small.json --folded "$OUT/trace_small.folded" "${QUICK[@]}" --json
assert_file prof-folded "$OUT/trace_small.folded" 'Frame;Update;Physics 14000'
expect 1 prof-budget    "$BIN/eng-frame-profile" --trace $F/trace_small.json --budget-ms 16.667 --max-over-budget 0 "${QUICK[@]}"
expect 0 prof-synth     "$BIN/eng-frame-profile" --n 200 --write-trace "$OUT/synthetic_trace.json" "${QUICK[@]}"
assert_file prof-trace "$OUT/synthetic_trace.json" 'traceEvents'
expect 0 prof-reparse   "$BIN/eng-frame-profile" --trace "$OUT/synthetic_trace.json" "${QUICK[@]}"
expect 2 prof-badjson   "$BIN/eng-frame-profile" --trace $F/frame_graph.toml

# --- eng-spatial
expect 0 spatial-pass   "$BIN/eng-spatial" --n 3000 --queries 300 --rays 300 "${QUICK[@]}" --json
assert_file spatial-bvh "$OUT/spatial-pass.out" 'raycasts-match-brute:bvh'
expect 1 spatial-gate   "$BIN/eng-spatial" --n 1000 --queries 50 --rays 50 --skip-brute "${QUICK[@]}" --max-ns-per-op 0.001

# --- eng-math-bench
expect 0 math-pass      "$BIN/eng-math-bench" --n 20000 "${QUICK[@]}" --json
expect 1 math-fxtol     "$BIN/eng-math-bench" --n 20000 "${QUICK[@]}" --fx-tolerance 0.0000001
expect 1 math-gate      "$BIN/eng-math-bench" --n 20000 "${QUICK[@]}" --max-ns-per-op 0.001

# --- eng-serialize
expect 0 ser-fixture    "$BIN/eng-serialize" --input $F/game_state.json --write-bin "$OUT/game_state.bin" "${QUICK[@]}" --json
assert_file ser-bin "$OUT/game_state.bin" 'GDS'
expect 0 ser-synth      "$BIN/eng-serialize" --n 2000 "${QUICK[@]}" --max-size-ratio 0.5
expect 1 ser-ratio      "$BIN/eng-serialize" --n 2000 "${QUICK[@]}" --max-size-ratio 0.01
expect 2 ser-badinput   "$BIN/eng-serialize" --input $F/trace_small.json

# --- eng-hotreload
expect 0 hot-plan       "$BIN/eng-hotreload" --root $H/assets --graph $H/graph.toml --manifest $H/manifest.json --write-manifest "$OUT/manifest_new.json" --n 2000 "${QUICK[@]}" --json
assert_file hot-order "$OUT/hot-plan.out" '"levels/cave.lvl"'
assert_file hot-manifest "$OUT/manifest_new.json" 'shaders/common.glsl'
expect 0 hot-clean      "$BIN/eng-hotreload" --root $H/assets --graph $H/graph.toml --manifest $H/manifest_clean.json --fail-on-change --n 0
expect 1 hot-changed    "$BIN/eng-hotreload" --root $H/assets --graph $H/graph.toml --manifest $H/manifest.json --fail-on-change --n 0
expect 1 hot-cycle      "$BIN/eng-hotreload" --root $H/assets --graph $H/graph_cycle.toml --n 0
expect 1 hot-gate       "$BIN/eng-hotreload" --n 1000 "${QUICK[@]}" --max-ns-per-op 0.001

# --- eng-event-bus
expect 0 bus-pass       "$BIN/eng-event-bus" --n 50000 --capacity 256 "${QUICK[@]}" --json
assert_file bus-lossless "$OUT/bus-pass.out" 'lossless:spsc-ring'
expect 1 bus-gate       "$BIN/eng-event-bus" --n 20000 "${QUICK[@]}" --max-ns-per-op 0.001
expect 2 bus-badarg     "$BIN/eng-event-bus" --capacity 0

# --- eng-string-intern
expect 0 intern-fixture "$BIN/eng-string-intern" --input $F/asset_names.txt --fail-on-collision "${QUICK[@]}" --json
assert_file intern-unique "$OUT/intern-fixture.out" '"unique_names": 23'
expect 1 intern-8bit    "$BIN/eng-string-intern" --n 2000 --hash fnv32,xxh64 --bits 8 --fail-on-collision "${QUICK[@]}"
expect 1 intern-gate    "$BIN/eng-string-intern" --n 2000 "${QUICK[@]}" --max-ns-per-op 0.001
expect 2 intern-badhash "$BIN/eng-string-intern" --hash md5

echo
echo "$PASS checks passed, $FAIL failed"
[[ "$FAIL" == 0 ]]
