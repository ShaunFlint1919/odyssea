#!/usr/bin/env bash
# Benchmark the optimized gs-* hot paths on heavy workloads.
# Builds with the shared `bench-fast` profile and prints the median wall time
# of RUNS back-to-back runs per workload (default 5).
# Usage: scripts/bench.sh [RUNS]
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
RUNS="${1:-5}"
FX="$ROOT/fixtures"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cargo build --quiet --profile bench-fast --bins
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/bench-fast"

# Workloads: harder puzzle levels and deeper / bigger self-play variants.
cat >"$WORK/hard.txt" <<'LEVELS'
; Open Vault A
##########
#        #
#  $ $   #
#   ..   #
#  .$$.  #
#    @   #
#        #
##########

; Open Vault B
###########
#    #    #
# $  .  $ #
#  ## ##  #
# .  @  . #
#  $   $  #
#    .    #
#  $ .    #
###########

; Long Hall
############
#.  $   #  #
#  ## $   .#
# .  # ## ##
#  $  @   .#
##   ##$   #
 #.     $  #
 ###########
LEVELS
sed 's/^depth = 3/depth = 4/' "$FX/board_ford.toml" >"$WORK/ford4.toml"
sed 's/^depth = 3/depth = 4/' "$FX/board_ridge.toml" >"$WORK/ridge4.toml"
sed 's/^depth = 10/depth = 14/' "$FX/board_pebbles.toml" >"$WORK/peb14.toml"
sed -e 's/^width = 8/width = 12/' -e 's/^height = 8/height = 12/' -e 's/^moves = 20/moves = 40/' \
  "$FX/match3_ok.toml" >"$WORK/m3big.toml"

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
  printf '%-44s %8ss\n' "$label" "$(median "$@")"
}

echo "median of $RUNS runs (bench-fast profile)"
bench "gs-puzzle-solve 3 hard levels (6.2M states)" "$BIN/gs-puzzle-solve" "$WORK/hard.txt" --max-states 20000000
bench "gs-boardgame ford depth 4, 200 games" "$BIN/gs-boardgame" "$WORK/ford4.toml" --games 200
bench "gs-boardgame ridge depth 4, 40 games" "$BIN/gs-boardgame" "$WORK/ridge4.toml" --games 40
bench "gs-boardgame pebbles depth 14, 200 games" "$BIN/gs-boardgame" "$WORK/peb14.toml" --games 200
bench "gs-match3 12x12, 40 moves, 3000 trials" "$BIN/gs-match3" "$WORK/m3big.toml" --trials 3000
bench "gs-deck 200k trials" "$BIN/gs-deck" "$FX/deck_ok.toml" --trials 200000
bench "gs-roguelike-run 200k runs" "$BIN/gs-roguelike-run" "$FX/rogue_ok.toml" --runs 200000
bench "gs-tactics 4000 battles/pair" "$BIN/gs-tactics" "$FX/tactics_ok.toml" --battles 4000
