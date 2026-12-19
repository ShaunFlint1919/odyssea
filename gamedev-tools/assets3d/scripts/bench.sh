#!/usr/bin/env bash
# Encoder benchmark: the unoptimised reference search vs the optimised one,
# interleaved over several rounds (best time wins) so machine load affects
# both equally. Asserts the outputs are byte-identical (FNV-1a hash).
# Usage: scripts/bench.sh [SIZE] [ROUNDS]   (single-threaded by default)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
SIZE="${1:-512}"
ROUNDS="${2:-3}"
cargo build --quiet --profile bench-fast
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
B="$TARGET/bench-fast"
OUT="$ROOT/out/bench"
mkdir -p "$OUT"
IMG="$OUT/bench_$SIZE.png"
"$B/a3d-fixtures" --out-dir "$OUT/fixtures" --bench-size "$SIZE" --bench-out "$IMG" >/dev/null
export RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-1}"

# run <label> <cmd...>: prints "ms hash" from the tool's JSON report
run() {
  "$@" --json | sed -n 's/.*"best_ms": \([0-9.]*\).*/\1/p; s/.*"hash": "\([0-9a-f]*\)".*/\1/p' | paste -sd' '
}

bench() {
  local name="$1" ref="$2" opt="$3" best_r=999999 best_o=999999 hr="" ho=""
  for _ in $(seq "$ROUNDS"); do
    read -r t h < <(run $ref)
    hr="$h"
    best_r=$(awk -v a="$t" -v b="$best_r" 'BEGIN{print (a<b)?a:b}')
    read -r t h < <(run $opt)
    ho="$h"
    best_o=$(awk -v a="$t" -v b="$best_o" 'BEGIN{print (a<b)?a:b}')
  done
  local same="yes"
  [[ "$hr" == "$ho" ]] || same="NO"
  printf '| %s | %.1f | %.1f | %.2fx | %s | %s |\n' "$name" "$best_r" "$best_o" \
    "$(awk -v a="$best_r" -v b="$best_o" 'BEGIN{print a/b}')" "$ho" "$same"
  [[ "$same" == "yes" ]]
}

echo "${SIZE}x${SIZE}, RAYON_NUM_THREADS=$RAYON_NUM_THREADS, best of $ROUNDS"
echo
echo "| encoder | reference ms | optimised ms | speedup | output hash | identical |"
echo "|---|---|---|---|---|---|"
bench "BC1 cluster fit" \
  "$B/a3d-bc1 encode $IMG -o $OUT/ref.dds --format bc1 --method cluster-ref" \
  "$B/a3d-bc1 encode $IMG -o $OUT/opt.dds --format bc1 --method cluster"
bench "BC3 cluster fit" \
  "$B/a3d-bc1 encode $IMG -o $OUT/ref3.dds --format bc3 --method cluster-ref" \
  "$B/a3d-bc1 encode $IMG -o $OUT/opt3.dds --format bc3 --method cluster"
bench "ETC2 (+-1 search, planar)" \
  "$B/a3d-etc2 encode $IMG -o $OUT/ref.ktx --reference" \
  "$B/a3d-etc2 encode $IMG -o $OUT/opt.ktx"
bench "ETC1 (+-1 search)" \
  "$B/a3d-etc2 encode $IMG -o $OUT/ref1.ktx --etc1 --reference" \
  "$B/a3d-etc2 encode $IMG -o $OUT/opt1.ktx --etc1"
bench "ETC2 --fast" \
  "$B/a3d-etc2 encode $IMG -o $OUT/reff.ktx --fast --reference" \
  "$B/a3d-etc2 encode $IMG -o $OUT/optf.ktx --fast"
cmp -s "$OUT/ref.dds" "$OUT/opt.dds" && cmp -s "$OUT/ref3.dds" "$OUT/opt3.dds" &&
  cmp -s "$OUT/ref.ktx" "$OUT/opt.ktx" && cmp -s "$OUT/ref1.ktx" "$OUT/opt1.ktx" &&
  cmp -s "$OUT/reff.ktx" "$OUT/optf.ktx" && echo && echo "all output files byte-identical"
