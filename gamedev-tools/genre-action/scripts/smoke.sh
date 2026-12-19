#!/usr/bin/env bash
# Smoke test: build every ga-* tool, run pass/fail/usage cases and assert the
# exit codes (0 pass, 1 check failure, 2 usage/IO/parse error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/out"
mkdir -p "$OUT"

cargo build --quiet --bins
TARGET="$(cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
BIN="$TARGET/debug"
F="$ROOT/fixtures"

passed=0
failed=0

# check <expected-exit> <label> <binary> [args...]
check() {
  local want="$1" label="$2" bin="$3"
  shift 3
  local got=0
  "$BIN/$bin" "$@" >"$OUT/$label.txt" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
    printf '  ok   %-34s exit %s\n' "$label" "$got"
  else
    failed=$((failed + 1))
    printf '  FAIL %-34s exit %s (want %s), see out/%s.txt\n' "$label" "$got" "$want" "$label"
  fi
}

echo "== ga-jump"
check 0 jump-pass ga-jump --params "$F/jump_params.toml" --level "$F/jump_level_pass.txt"
check 0 jump-pass-json ga-jump --params "$F/jump_params.toml" --level "$F/jump_level_pass.txt" --json
check 1 jump-fail ga-jump --params "$F/jump_params.toml" --level "$F/jump_level_fail.txt"
check 0 jump-arc-only ga-jump --params "$F/jump_params.toml"
check 2 jump-missing ga-jump --params "$F/nope.toml"

echo "== ga-gates"
check 0 gates-pass ga-gates "$F/gates_world_pass.toml"
check 0 gates-trick-allowed ga-gates "$F/gates_world_pass.toml" --trick spore-bounce --json
check 1 gates-trick-break ga-gates "$F/gates_world_pass.toml" --trick spore-bounce --forbid-breaks
check 1 gates-backtrack ga-gates "$F/gates_world_pass.toml" --max-leg 3
check 1 gates-fail ga-gates "$F/gates_world_fail.toml"
check 2 gates-badfile ga-gates "$F/jump_level_pass.txt"

echo "== ga-framedata"
check 0 framedata-pass ga-framedata "$F/framedata_pass.toml"
check 0 framedata-json ga-framedata "$F/framedata_pass.toml" --json
check 1 framedata-fail ga-framedata "$F/framedata_fail.toml"
check 1 framedata-maxunsafe ga-framedata "$F/framedata_pass.toml" --max-unsafe 15
check 0 framedata-vs ga-framedata "$F/framedata_pass.toml" --vs "$F/framedata_fail.toml"

echo "== ga-ttk"
check 0 ttk-pass ga-ttk "$F/ttk_pass.toml"
check 0 ttk-json ga-ttk "$F/ttk_pass.toml" --json
check 1 ttk-fail ga-ttk "$F/ttk_fail.toml"
check 2 ttk-badranges ga-ttk "$F/ttk_pass.toml" --ranges 5,abc

echo "== ga-recoil"
check 0 recoil-pass ga-recoil analyze "$F/recoil_pass.csv"
check 1 recoil-fail ga-recoil analyze "$F/recoil_fail.csv"
check 1 recoil-drift ga-recoil analyze "$F/recoil_pass.csv" --max-drift 0.5
check 0 recoil-generate ga-recoil generate "$F/recoil_gen.toml" --seed 7 --out "$OUT/recoil_seed7.csv"
check 0 recoil-generated-analyze ga-recoil analyze "$OUT/recoil_seed7.csv" --min-score 55
check 1 recoil-generate-fail ga-recoil generate "$F/recoil_gen_fail.toml" --out "$OUT/recoil_never.csv"
check 2 recoil-usage ga-recoil analyze

echo "== ga-zone"
check 0 zone-pass ga-zone --map "$F/zone_map.txt" --plan "$F/zone_plan_pass.toml" --seed 1
check 0 zone-pass-seed2 ga-zone --map "$F/zone_map.txt" --plan "$F/zone_plan_pass.toml" --seed 2 --json
check 1 zone-fail ga-zone --map "$F/zone_map.txt" --plan "$F/zone_plan_fail.toml"
check 2 zone-badmap ga-zone --map "$F/jump_level_pass.txt" --plan "$F/zone_plan_pass.toml"

echo "== ga-rhythm"
check 0 rhythm-pass ga-rhythm "$F/rhythm_pass.toml"
check 0 rhythm-json ga-rhythm "$F/rhythm_pass.toml" --json
check 1 rhythm-fail ga-rhythm "$F/rhythm_fail.toml"
check 2 rhythm-badfile ga-rhythm "$F/ttk_pass.toml"

echo "== ga-sports-sim"
check 0 sports-pass ga-sports-sim "$F/sports_league_pass.toml" --seed 4
check 0 sports-json ga-sports-sim "$F/sports_league_pass.toml" --seed 4 --seasons 100 --json
check 1 sports-fail ga-sports-sim "$F/sports_league_fail.toml"

echo "== ga-survival"
check 0 survival-pass ga-survival "$F/survival_pass.toml" --days 7
check 0 survival-json ga-survival "$F/survival_pass.toml" --days 3 --seed 9 --json
check 1 survival-fail ga-survival "$F/survival_fail.toml"

echo "== ga-production"
check 0 production-pass ga-production "$F/production_pass.toml"
check 0 production-json ga-production "$F/production_pass.toml" --json
check 1 production-cycle ga-production "$F/production_fail.toml"
check 1 production-overbudget ga-production "$F/production_overbudget.toml"
check 1 production-target-override ga-production "$F/production_pass.toml" --target festival-lantern=18
check 2 production-badtarget ga-production "$F/production_pass.toml" --target lamp-oil=abc

# Determinism: same seed must give identical output.
"$BIN/ga-zone" --map "$F/zone_map.txt" --plan "$F/zone_plan_pass.toml" --seed 5 --json >"$OUT/zone-det-a.json"
"$BIN/ga-zone" --map "$F/zone_map.txt" --plan "$F/zone_plan_pass.toml" --seed 5 --json >"$OUT/zone-det-b.json"
if cmp -s "$OUT/zone-det-a.json" "$OUT/zone-det-b.json"; then
  passed=$((passed + 1)); echo "  ok   zone-determinism"
else
  failed=$((failed + 1)); echo "  FAIL zone-determinism"
fi
"$BIN/ga-sports-sim" "$F/sports_league_pass.toml" --seed 8 --seasons 50 --json >"$OUT/sports-det-a.json"
"$BIN/ga-sports-sim" "$F/sports_league_pass.toml" --seed 8 --seasons 50 --json >"$OUT/sports-det-b.json"
if cmp -s "$OUT/sports-det-a.json" "$OUT/sports-det-b.json"; then
  passed=$((passed + 1)); echo "  ok   sports-determinism"
else
  failed=$((failed + 1)); echo "  FAIL sports-determinism"
fi

if [[ "$failed" -ne 0 ]]; then
  echo "$failed checks FAILED, $passed checks passed"
  exit 1
fi
echo "$passed checks passed"
