#!/usr/bin/env bash
# Smoke test: build every ai-* tool, run it on the fixtures and assert exit codes.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/out"
FX="$ROOT/fixtures"
mkdir -p "$OUT"

cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="${TARGET_DIR:-$ROOT/target}/debug"

pass=0
fail=0

# check <expected-exit> <label> <cmd...>; stdout+stderr go to out/<label>.log
check() {
  local want="$1" label="$2"
  shift 2
  local got=0
  "$@" >"$OUT/$label.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    pass=$((pass + 1))
    printf '  ok    %-34s exit %s\n' "$label" "$got"
  else
    fail=$((fail + 1))
    printf '  FAIL  %-34s exit %s (want %s), see %s\n' "$label" "$got" "$want" "$OUT/$label.log"
  fi
}

echo "== ai-pathbench"
check 0 pathbench_arena        "$BIN/ai-pathbench" --scenario "$FX/path_arena.json" --repeat 5
check 0 pathbench_weighted4    "$BIN/ai-pathbench" --scenario "$FX/path_weighted4.json"
check 0 pathbench_movingai     "$BIN/ai-pathbench" --scenario "$FX/path_movingai.json" --json
check 0 pathbench_islands      "$BIN/ai-pathbench" --scenario "$FX/path_islands.json"
check 0 pathbench_query        "$BIN/ai-pathbench" --map "$FX/maps/arena.txt" --from 0,0 --to 19,9 --json
check 1 pathbench_bad          "$BIN/ai-pathbench" --scenario "$FX/path_bad.json"
check 2 pathbench_missing      "$BIN/ai-pathbench" --scenario "$FX/does_not_exist.json"
check 2 pathbench_badalgo      "$BIN/ai-pathbench" --scenario "$FX/path_arena.json" --algo bfs

echo "== ai-navgrid"
check 0 navgrid_narrow_small   "$BIN/ai-navgrid" "$FX/maps/narrow.txt" --radii 0.4 --max-islands 1 --connect-markers SG --out-dir "$OUT/navgrid"
check 1 navgrid_narrow_big     "$BIN/ai-navgrid" "$FX/maps/narrow.txt" --radii 0.4,1.0 --max-islands 1
check 1 navgrid_islands        "$BIN/ai-navgrid" "$FX/maps/islands.txt" --max-islands 1 --json
check 2 navgrid_no_marker      "$BIN/ai-navgrid" "$FX/maps/narrow.txt" --connect-markers SQ

echo "== ai-bt"
check 0 bt_validate            "$BIN/ai-bt" validate "$FX/bt_guard.json" --strict
check 0 bt_sim                 "$BIN/ai-bt" sim "$FX/bt_guard.json" --timeline "$FX/bt_guard_timeline.json"
check 0 bt_sim_json            "$BIN/ai-bt" --json sim "$FX/bt_guard.json" --timeline "$FX/bt_guard_timeline.json"
check 1 bt_sim_bad             "$BIN/ai-bt" sim "$FX/bt_guard.json" --timeline "$FX/bt_guard_timeline_bad.json"
check 1 bt_validate_broken     "$BIN/ai-bt" validate "$FX/bt_broken.json"
check 2 bt_sim_broken          "$BIN/ai-bt" sim "$FX/bt_broken.json" --timeline "$FX/bt_guard_timeline.json"

echo "== ai-utility"
check 0 utility_soldier        "$BIN/ai-utility" "$FX/utility_soldier.toml" --plot
check 0 utility_sampled        "$BIN/ai-utility" "$FX/utility_soldier.toml" --steps 50 --max-samples 20000 --seed 7 --json
check 0 utility_at             "$BIN/ai-utility" "$FX/utility_soldier.toml" --at health=20,ammo=3
check 1 utility_never_chosen   "$BIN/ai-utility" "$FX/utility_broken.toml"
check 1 utility_dominant       "$BIN/ai-utility" "$FX/utility_dominant.toml"

echo "== ai-goap"
check 0 goap_villager          "$BIN/ai-goap" "$FX/goap_villager.toml"
check 0 goap_villager_poor     "$BIN/ai-goap" "$FX/goap_villager.toml" --set has_money=false --json
check 1 goap_broken            "$BIN/ai-goap" "$FX/goap_broken.toml"
check 2 goap_unknown_goal      "$BIN/ai-goap" "$FX/goap_villager.toml" --goal fly

echo "== ai-flowfield"
check 0 flowfield_arena        "$BIN/ai-flowfield" "$FX/maps/arena.txt" --agents 200 --seed 3 --ascii "$OUT/flowfield_arena.txt" --field-json "$OUT/flowfield_arena.json"
check 0 flowfield_weighted     "$BIN/ai-flowfield" "$FX/maps/weighted.txt" --goal 0,0 --four --json
check 1 flowfield_islands      "$BIN/ai-flowfield" "$FX/maps/islands.txt"
check 0 flowfield_islands_ok   "$BIN/ai-flowfield" "$FX/maps/islands.txt" --allow-unreachable
check 2 flowfield_no_goal      "$BIN/ai-flowfield" "$FX/maps/guards.txt"

echo "== ai-crowd"
check 0 crowd_ok               "$BIN/ai-crowd" "$FX/maps/crowd_ok.txt" --params "$FX/crowd_params.toml" --dump "$OUT/crowd_ok.json"
check 0 crowd_dense            "$BIN/ai-crowd" "$FX/maps/crowd_ok.txt" --agents 40 --seed 2 --json
check 1 crowd_trapped          "$BIN/ai-crowd" "$FX/maps/crowd_trapped.txt"
check 1 crowd_collisions       "$BIN/ai-crowd" "$FX/maps/crowd_ok.txt" --agents 40 --seed 2 --max-collisions 0

echo "== ai-perception"
check 0 perception_guards      "$BIN/ai-perception" test "$FX/perception_guards.json"
check 0 perception_coverage    "$BIN/ai-perception" coverage "$FX/perception_guards.json" --observer east_guard --out "$OUT/coverage_east.txt"
check 1 perception_bad         "$BIN/ai-perception" --json test "$FX/perception_bad.json"
check 2 perception_no_observer "$BIN/ai-perception" coverage "$FX/perception_guards.json" --observer ghost

echo "== ai-influence"
check 0 influence_skirmish     "$BIN/ai-influence" "$FX/influence_skirmish.json" --ascii "$OUT/influence.txt" --values "$OUT/influence_values.json"
check 0 influence_json         "$BIN/ai-influence" "$FX/influence_skirmish.json" --json
check 1 influence_bad          "$BIN/ai-influence" "$FX/influence_bad.json"

echo "== ai-mcts"
check 0 mcts_solve_ttt         "$BIN/ai-mcts" solve --game ttt --expect draw
check 1 mcts_solve_ttt_wrong   "$BIN/ai-mcts" solve --game ttt --expect win
check 0 mcts_solve_443         "$BIN/ai-mcts" solve --game mnk --width 4 --height 4 --k 3 --expect win --json
check 0 mcts_solve_c4_mid      "$BIN/ai-mcts" solve --game c4 --moves 3,3,2,4 --depth 6
check 0 mcts_match_ttt         "$BIN/ai-mcts" match --game ttt --p1 mcts:800 --p2 random --games 20 --min-p1-score 0.8
check 0 mcts_match_c4          "$BIN/ai-mcts" match --game c4 --p1 mcts:1500 --p2 alphabeta:4 --games 4 --json
check 1 mcts_match_unbalanced  "$BIN/ai-mcts" match --game ttt --p1 random --p2 mcts:800 --games 10 --min-p1-score 0.5
check 2 mcts_bad_bot           "$BIN/ai-mcts" match --p1 genius

echo "== usage errors"
for t in pathbench navgrid bt utility goap flowfield crowd perception influence mcts; do
  check 0 "help_$t" "$BIN/ai-$t" --help
done
check 2 usage_unknown_flag     "$BIN/ai-navgrid" --frobnicate

echo
echo "$pass checks passed"
if [[ "$fail" -gt 0 ]]; then
  echo "$fail checks FAILED"
  exit 1
fi
