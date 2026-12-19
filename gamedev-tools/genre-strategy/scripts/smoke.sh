#!/usr/bin/env bash
# Smoke test: build every gs-* tool, run it on passing and failing fixtures,
# and assert the exit codes (0 pass, 1 check failure, 2 usage/IO/parse error).
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
OUT="$ROOT/out"
mkdir -p "$OUT"

cargo build --quiet --bins
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/debug"
FX="$ROOT/fixtures"

passed=0
failed=0

# check <expected-exit> <name> <binary> [args...]
check() {
  local expected="$1" name="$2" bin="$3"
  shift 3
  local code=0
  "$BIN/$bin" "$@" >"$OUT/$name.txt" 2>"$OUT/$name.err" || code=$?
  if [[ "$code" == "$expected" ]]; then
    passed=$((passed + 1))
    printf '  ok    %-28s exit %s\n' "$name" "$code"
  else
    failed=$((failed + 1))
    printf '  FAIL  %-28s exit %s (expected %s)\n' "$name" "$code" "$expected"
    tail -5 "$OUT/$name.txt" "$OUT/$name.err" || true
  fi
}

echo "== gs-deck"
check 0 deck-ok gs-deck "$FX/deck_ok.toml"
check 1 deck-starved gs-deck "$FX/deck_starved.toml"
check 0 deck-ok-json gs-deck "$FX/deck_ok.toml" --json --trials 5000

echo "== gs-card-balance"
check 0 cards-ok gs-card-balance "$FX/cards_ok.toml"
check 1 cards-broken gs-card-balance "$FX/cards_broken.toml" --json

echo "== gs-match3"
check 0 match3-ok gs-match3 "$FX/match3_ok.toml"
check 1 match3-hard gs-match3 "$FX/match3_hard.toml"
check 1 match3-badboard gs-match3 "$FX/match3_badboard.toml" --trials 50

echo "== gs-puzzle-solve"
check 0 puzzle-ok gs-puzzle-solve "$FX/puzzle_ok.txt"
check 1 puzzle-stuck gs-puzzle-solve "$FX/puzzle_stuck.txt" --json

echo "== gs-roguelike-run"
check 0 rogue-ok gs-roguelike-run "$FX/rogue_ok.toml"
check 1 rogue-op-item gs-roguelike-run "$FX/rogue_op_item.toml" --json

echo "== gs-tactics"
check 0 tactics-ok gs-tactics "$FX/tactics_ok.toml"
check 1 tactics-broken gs-tactics "$FX/tactics_broken.toml" --battles 200

echo "== gs-techtree"
check 0 techtree-ok gs-techtree "$FX/techtree_ok.toml"
check 1 techtree-broken gs-techtree "$FX/techtree_broken.toml" --json

echo "== gs-idle"
check 0 idle-ok gs-idle "$FX/idle_ok.toml"
check 1 idle-wall gs-idle "$FX/idle_wall.toml"

echo "== gs-td-waves"
check 0 td-ok gs-td-waves "$FX/td_ok.toml"
check 1 td-impossible gs-td-waves "$FX/td_impossible.toml" --json

echo "== gs-boardgame"
check 0 board-ford gs-boardgame "$FX/board_ford.toml"
check 1 board-pebbles gs-boardgame "$FX/board_pebbles.toml" --games 40
check 1 board-ridge gs-boardgame "$FX/board_ridge.toml" --games 60

echo "== usage / IO errors"
check 2 err-missing-file gs-deck "$FX/does_not_exist.toml"
check 2 err-bad-parse gs-techtree "$FX/puzzle_ok.txt"
check 2 err-bad-flag gs-idle --no-such-flag
check 2 err-bad-level gs-puzzle-solve "$FX/deck_ok.toml"

echo "== determinism"
"$BIN/gs-roguelike-run" "$FX/rogue_ok.toml" --runs 3000 --seed 42 --json >"$OUT/det-a.json" || true
"$BIN/gs-roguelike-run" "$FX/rogue_ok.toml" --runs 3000 --seed 42 --json >"$OUT/det-b.json" || true
if cmp -s "$OUT/det-a.json" "$OUT/det-b.json"; then
  passed=$((passed + 1))
  echo "  ok    same seed, same report"
else
  failed=$((failed + 1))
  echo "  FAIL  same seed produced different reports"
fi

if [[ "$failed" -gt 0 ]]; then
  echo "$failed checks FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
