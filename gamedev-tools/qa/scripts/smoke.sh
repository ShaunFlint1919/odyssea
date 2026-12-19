#!/usr/bin/env bash
# Smoke test: build, then run every qa-* tool on passing and failing inputs
# and assert the exit codes (0 = pass, 1 = check failure, 2 = usage/IO error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/debug"
F="$ROOT/fixtures"
OUT="$ROOT/out"
rm -rf "$OUT"
mkdir -p "$OUT"

passed=0
failed=0

# expect <exit-code> <name> <command...>
expect() {
  local want="$1" name="$2"
  shift 2
  local log="$OUT/log_${name}.txt"
  set +e
  "$@" >"$log" 2>&1
  local got=$?
  set -e
  if [ "$got" -eq "$want" ]; then
    passed=$((passed + 1))
    printf '  ok   %-34s (exit %d)\n' "$name" "$got"
  else
    failed=$((failed + 1))
    printf '  FAIL %-34s expected exit %d, got %d (see %s)\n' "$name" "$want" "$got" "$log"
  fi
}

# expect_file <name> <path>: file must exist and be non-empty
expect_file() {
  if [ -s "$2" ]; then
    passed=$((passed + 1))
    printf '  ok   %-34s (%s)\n' "$1" "$(basename "$2")"
  else
    failed=$((failed + 1))
    printf '  FAIL %-34s missing output %s\n' "$1" "$2"
  fi
}

echo "== qa-input-fuzz"
expect 0 input-gen          "$BIN/qa-input-fuzz" gen --seed 1 --frames 600 --out "$OUT/gen.jsonl"
expect 0 input-gen-deterministic cmp "$OUT/gen.jsonl" "$F/input/clean.jsonl"
expect 0 input-run-clean    "$BIN/qa-input-fuzz" run "$F/input/clean.jsonl"
expect 1 input-run-crash    "$BIN/qa-input-fuzz" run "$F/input/crash_seed5.jsonl" --json
expect 0 input-fuzz-pass    "$BIN/qa-input-fuzz" fuzz --seed 1 --runs 4
expect 1 input-fuzz-finds   "$BIN/qa-input-fuzz" fuzz --seed 1 --runs 50 --save-dir "$OUT/fuzz_fail"
expect 0 input-shrink       "$BIN/qa-input-fuzz" shrink "$F/input/crash_seed5.jsonl" --out "$OUT/min.jsonl"
expect 1 input-run-shrunk   "$BIN/qa-input-fuzz" run "$OUT/min.jsonl"
expect 2 input-shrink-clean "$BIN/qa-input-fuzz" shrink "$F/input/clean.jsonl" --out "$OUT/x.jsonl"

echo "== qa-soak"
expect 0 soak-healthy       "$BIN/qa-soak" analyze "$F/soak/healthy.csv"
expect 1 soak-leaky         "$BIN/qa-soak" analyze "$F/soak/leaky.csv" --json
expect 2 soak-missing       "$BIN/qa-soak" analyze "$F/soak/nope.csv"

echo "== qa-crash-dedup"
expect 0 crash-baseline     "$BIN/qa-crash-dedup" "$F/crash/known_crashes.json" --baseline "$F/crash/baseline.json"
expect 1 crash-new-sigs     "$BIN/qa-crash-dedup" "$F/crash/nightly_crashes.json" --baseline "$F/crash/baseline.json" --json
expect 0 crash-write-base   "$BIN/qa-crash-dedup" "$F/crash/known_crashes.json" --write-baseline "$OUT/baseline.json"
expect 0 crash-base-match   cmp "$OUT/baseline.json" "$F/crash/baseline.json"
expect 2 crash-bad-json     "$BIN/qa-crash-dedup" "$F/perf/base.json"

echo "== qa-heatmap"
expect 0 heatmap-good       "$BIN/qa-heatmap" analyze "$F/heatmap/good_coverage.csv" --bounds 0,0,200,100 --png "$OUT/heatmap_good.png"
expect_file heatmap-png     "$OUT/heatmap_good.png"
expect 1 heatmap-poor       "$BIN/qa-heatmap" analyze "$F/heatmap/poor_coverage.csv" --bounds 0,0,200,100 --png "$OUT/heatmap_poor.png" --json
expect 2 heatmap-bad-bounds "$BIN/qa-heatmap" analyze "$F/heatmap/good_coverage.csv" --bounds 10,0,0,100

echo "== qa-screenshot-diff"
expect 0 shot-gen           "$BIN/qa-screenshot-diff" gen --out-dir "$OUT/screens"
expect 0 shot-gen-deterministic cmp "$OUT/screens/regression.png" "$F/screens/regression.png"
expect 0 shot-identical     "$BIN/qa-screenshot-diff" compare "$F/screens/baseline.png" "$F/screens/baseline.png"
expect 0 shot-aa-tolerated  "$BIN/qa-screenshot-diff" compare "$F/screens/baseline.png" "$F/screens/aa_shift.png"
expect 1 shot-hud-change    "$BIN/qa-screenshot-diff" compare "$F/screens/baseline.png" "$F/screens/hud_change.png"
expect 0 shot-hud-ignored   "$BIN/qa-screenshot-diff" compare "$F/screens/baseline.png" "$F/screens/hud_change.png" --ignore 0,0,320,15
expect 1 shot-regression    "$BIN/qa-screenshot-diff" compare "$F/screens/baseline.png" "$F/screens/regression.png" --diff-out "$OUT/diff_regression.png" --json
expect_file shot-diff-png   "$OUT/diff_regression.png"

echo "== qa-perf-regress"
expect 0 perf-same          "$BIN/qa-perf-regress" compare "$F/perf/base.json" "$F/perf/cand_same.json" --higher-is-better fps
expect 1 perf-slow          "$BIN/qa-perf-regress" compare "$F/perf/base.json" "$F/perf/cand_slow.json" --higher-is-better fps --json
expect 2 perf-bad-alpha     "$BIN/qa-perf-regress" compare "$F/perf/base.json" "$F/perf/cand_slow.json" --alpha 2

echo "== qa-config-fuzz"
expect 0 config-gen         "$BIN/qa-config-fuzz" gen "$F/config/game_settings.json" --out-dir "$OUT/mutants" --count 40 --seed 7
expect_file config-manifest "$OUT/mutants/manifest.json"
expect 0 config-robust      "$BIN/qa-config-fuzz" run "$OUT/mutants" -- bash "$F/config/robust_loader.sh" {}
expect 1 config-fragile     "$BIN/qa-config-fuzz" run "$OUT/mutants" --json -- bash "$F/config/fragile_loader.sh"
expect 2 config-not-json    "$BIN/qa-config-fuzz" gen "$F/testplan/compat_matrix.toml" --out-dir "$OUT/bad"

echo "== qa-flaky"
expect 0 flaky-tolerated    "$BIN/qa-flaky" "$F"/flaky/run{1,2,3,4}.xml --max-flaky 2
expect 1 flaky-newly-failing "$BIN/qa-flaky" "$F"/flaky/run{1,2,3,4,5}.xml --json
expect 2 flaky-malformed    "$BIN/qa-flaky" "$F/flaky/run1.xml" "$F/flaky/malformed.xml"

echo "== qa-progression"
expect 0 progression-ok     "$BIN/qa-progression" "$F/progression/balanced.toml" --seed 1
expect 1 progression-broken "$BIN/qa-progression" "$F/progression/broken.toml" --json

echo "== qa-testplan"
expect 0 testplan-gen       "$BIN/qa-testplan" gen "$F/testplan/compat_matrix.toml" --out "$OUT/plan.csv"
expect 0 testplan-verify    "$BIN/qa-testplan" verify "$F/testplan/compat_matrix.toml" "$OUT/plan.csv"
expect 1 testplan-incomplete "$BIN/qa-testplan" verify "$F/testplan/compat_matrix.toml" "$F/testplan/incomplete_plan.csv"
expect 1 testplan-max-cases "$BIN/qa-testplan" gen "$F/testplan/compat_matrix.toml" --max-cases 10 --json

echo
if [ "$failed" -ne 0 ]; then
  echo "$failed check(s) FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
