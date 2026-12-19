#!/usr/bin/env bash
# Smoke test: build every esp-* tool, run it on the fixtures and assert exit codes
# (0 ok, 1 check failure, 2 usage/IO/parse error) plus seed determinism.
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
    printf '  ok    %-36s exit %s\n' "$label" "$got"
  else
    fail=$((fail + 1))
    printf '  FAIL  %-36s exit %s (want %s), see %s\n' "$label" "$got" "$want" "$OUT/$label.log"
  fi
}

# same <label> <cmd...>: runs the command twice and requires byte-identical stdout.
same() {
  local label="$1"
  shift
  "$@" >"$OUT/$label.a" 2>&1 || true
  "$@" >"$OUT/$label.b" 2>&1 || true
  if cmp -s "$OUT/$label.a" "$OUT/$label.b"; then
    pass=$((pass + 1))
    printf '  ok    %-36s deterministic\n' "$label"
  else
    fail=$((fail + 1))
    printf '  FAIL  %-36s output differs between runs\n' "$label"
  fi
}

echo "== esp-bracket"
check 0 bracket_cup            "$BIN/esp-bracket" --event "$FX/bracket_cup.toml" --results "$FX/bracket_cup_results.json"
check 0 bracket_double_json    "$BIN/esp-bracket" --event "$FX/bracket_open.json" --seed 3 --json --export "$OUT/bracket_open_structure.json"
check 0 bracket_export_check   "$BIN/esp-bracket" --check "$OUT/bracket_open_structure.json"
check 0 bracket_force_single   "$BIN/esp-bracket" --event "$FX/bracket_open.json" --format single --out "$OUT/bracket_single.txt"
check 1 bracket_bad_results    "$BIN/esp-bracket" --event "$FX/bracket_cup.toml" --results "$FX/bracket_cup_bad_results.json"
check 1 bracket_broken         "$BIN/esp-bracket" --check "$FX/bracket_broken.json"
check 2 bracket_missing        "$BIN/esp-bracket" --event "$FX/does_not_exist.json"
same    bracket_seeded         "$BIN/esp-bracket" --event "$FX/bracket_open.json" --seed 9 --json

echo "== esp-swiss"
check 0 swiss_pair             "$BIN/esp-swiss" pair "$FX/swiss_round3.json"
check 0 swiss_standings        "$BIN/esp-swiss" standings "$FX/swiss_round3.json" --json
check 0 swiss_check            "$BIN/esp-swiss" check "$FX/swiss_round3.json"
check 0 swiss_simulate         "$BIN/esp-swiss" simulate "$FX/swiss_players.json" --rounds 6 --seed 4 --save "$OUT/swiss_sim.json"
check 0 swiss_check_sim        "$BIN/esp-swiss" check "$OUT/swiss_sim.json"
check 1 swiss_bad_check        "$BIN/esp-swiss" check "$FX/swiss_bad.json"
check 1 swiss_bad_pair         "$BIN/esp-swiss" pair "$FX/swiss_bad.json"
check 2 swiss_no_subcommand    "$BIN/esp-swiss"
same    swiss_seeded           "$BIN/esp-swiss" simulate "$FX/swiss_players.json" --rounds 5 --seed 11 --json

echo "== esp-roundrobin"
check 0 rr_generate            "$BIN/esp-roundrobin" "$FX/rr_league.toml" --seed 4 --save "$OUT/rr_schedule.json"
check 0 rr_check_generated     "$BIN/esp-roundrobin" "$FX/rr_league.toml" --check "$OUT/rr_schedule.json" --json
check 1 rr_bad_schedule        "$BIN/esp-roundrobin" "$FX/rr_league.toml" --check "$FX/rr_bad_schedule.json"
check 2 rr_bad_config          "$BIN/esp-roundrobin" "$FX/swiss_players.json"
same    rr_seeded              "$BIN/esp-roundrobin" "$FX/rr_league.toml" --seed 7 --json

echo "== esp-rating"
check 0 rating_duels           "$BIN/esp-rating" --history "$FX/rating_duels.json" --max-logloss 0.65
check 0 rating_synthetic_teams "$BIN/esp-rating" --synthetic 60,5,3000 --per-period 80 --warmup 400 --seed 2 --json
check 1 rating_threshold       "$BIN/esp-rating" --history "$FX/rating_duels.json" --max-logloss 0.4
check 1 rating_bad_history     "$BIN/esp-rating" --history "$FX/rating_bad.json"
check 2 rating_bad_synthetic   "$BIN/esp-rating" --synthetic 10,2
same    rating_seeded          "$BIN/esp-rating" --synthetic 40,3,1500 --seed 5 --json

echo "== esp-seeding"
check 0 seeding_field          "$BIN/esp-seeding" "$FX/seeding_field.json" --trials 20000 --check
check 0 seeding_given_json     "$BIN/esp-seeding" "$FX/seeding_field.json" --methods given,random --trials 20000 --json
check 1 seeding_unfair         "$BIN/esp-seeding" "$FX/seeding_unfair.json" --methods standard,given --check
check 2 seeding_bad_method     "$BIN/esp-seeding" "$FX/seeding_field.json" --methods snake
same    seeding_seeded         "$BIN/esp-seeding" "$FX/seeding_field.json" --trials 5000 --seed 3 --json

echo "== esp-ladder"
check 0 ladder_season          "$BIN/esp-ladder" "$FX/ladder_season.toml"
check 0 ladder_json            "$BIN/esp-ladder" "$FX/ladder_season.toml" --players 1500 --days 40 --replicas 2 --json
check 1 ladder_flat_targets    "$BIN/esp-ladder" "$FX/ladder_flat_targets.toml"
check 2 ladder_bad_config      "$BIN/esp-ladder" "$FX/bracket_cup.toml"
same    ladder_seeded          "$BIN/esp-ladder" "$FX/ladder_season.toml" --players 1000 --seed 8 --json

echo "== esp-spectator-delay"
check 0 spectator_match        "$BIN/esp-spectator-delay" --log "$FX/spectator_match.json"
check 0 spectator_generated    "$BIN/esp-spectator-delay" --generate 12 --seed 4 --delay 180 --json
check 1 spectator_leaky        "$BIN/esp-spectator-delay" --log "$FX/spectator_leaky.json"
check 1 spectator_whatif       "$BIN/esp-spectator-delay" --log "$FX/spectator_match.json" --delay 20
check 2 spectator_missing      "$BIN/esp-spectator-delay"
same    spectator_seeded       "$BIN/esp-spectator-delay" --generate 8 --seed 6 --json

echo "== esp-replay-index"
check 0 replay_match           "$BIN/esp-replay-index" --stream "$FX/replay_match.json" --chapters "$OUT/replay_chapters.txt"
check 0 replay_generated       "$BIN/esp-replay-index" --generate 2400 --seed 3 --reel 120 --json
check 1 replay_corrupt         "$BIN/esp-replay-index" --stream "$FX/replay_corrupt.json"
check 2 replay_bad_json        "$BIN/esp-replay-index" --stream "$FX/ladder_season.toml"
same    replay_seeded          "$BIN/esp-replay-index" --generate 1800 --seed 12 --json

echo "== esp-stats"
check 0 stats_season           "$BIN/esp-stats" --data "$FX/stats_season.json" --check-balance --leaderboard "$OUT/leaderboard.md" --format md
check 0 stats_csv              "$BIN/esp-stats" --data "$FX/stats_season.json" --metric kills_p10 --format csv --json
check 1 stats_side_bias        "$BIN/esp-stats" --generate 600 --seed 5 --check-balance --bootstrap 0
check 1 stats_invalid          "$BIN/esp-stats" --data "$FX/stats_invalid.json"
check 2 stats_bad_metric       "$BIN/esp-stats" --data "$FX/stats_season.json" --metric charisma
same    stats_seeded           "$BIN/esp-stats" --generate 80 --seed 9 --json

echo "== esp-schedule-check"
check 0 schedule_weekend       "$BIN/esp-schedule-check" "$FX/schedule_weekend.toml" --strict
check 0 schedule_fix           "$BIN/esp-schedule-check" "$FX/schedule_broken.toml" --fix --strict --save "$OUT/schedule_fixed.json"
check 0 schedule_fixed_recheck "$BIN/esp-schedule-check" "$OUT/schedule_fixed.json" --strict --json
check 1 schedule_broken        "$BIN/esp-schedule-check" "$FX/schedule_broken.toml"
check 2 schedule_missing       "$BIN/esp-schedule-check" "$FX/nope.toml"
same    schedule_fix_seeded    "$BIN/esp-schedule-check" "$FX/schedule_broken.toml" --fix --seed 5 --json

echo
if [[ "$fail" -ne 0 ]]; then
  echo "$fail checks FAILED, $pass passed"
  exit 1
fi
echo "$pass checks passed"
