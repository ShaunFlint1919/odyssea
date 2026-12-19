#!/usr/bin/env bash
# Reproduces the genre-action workloads of BENCHMARKS.md.
#
#   scripts/bench.sh                      # time the current tree (bench-fast profile)
#   BASE_BIN=/path/to/old/bench-fast scripts/bench.sh
#                                         # A/B: alternate old/new binaries run by run,
#                                         # print speedups and diff all outputs
#   RUNS=9 ONLY=rhythm,zone scripts/bench.sh
#
# Inputs are generated (seeded, python3 stdlib only) into $WORK (default: a temp dir).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet --profile bench-fast --bins
TARGET="$(cargo metadata --format-version 1 --no-deps | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
NEW_BIN="$TARGET/bench-fast"
WORK="${WORK:-$(mktemp -d)}"
mkdir -p "$WORK"
echo "work dir: $WORK"
F="$ROOT/fixtures"

if [[ ! -f "$WORK/.generated" ]]; then
  (cd "$WORK" && python3 - <<'PY'
import math, random
random.seed(11)
# Rhythm chart: ~55k notes on 8 lanes with chords and holds.
L = ['title = "Big"', 'bpm = 150.0', 'offset_ms = 80.0', 'lanes = 8', 'subdivisions = [1, 2, 4]',
     'declared_difficulty = 6.0', 'notes = [']
t = 80.0
for i in range(40000):
    t += random.choice([100, 100, 200, 400])
    for ln in random.sample(range(8), random.choice([1, 1, 1, 2, 3])):
        if random.random() < 0.08:
            L.append(f'  [{t}, {ln}, {random.choice([200, 400, 800])}],')
        else:
            L.append(f'  [{t}, {ln}],')
L.append(']')
open('rhythm_big.toml', 'w').write('\n'.join(L) + '\n')
# Battle-royale island 400x400 with a wavy coast; strict land fraction forces many
# rejected circle samples.
rows = []
for r in range(400):
    rows.append(''.join('.' if math.hypot(c - 200, r - 200) < 170 + math.sin(c * 0.07) * math.cos(r * 0.05) * 25
                        else '~' for c in range(400)))
open('zone_big.txt', 'w').write('\n'.join(rows) + '\n')
P = ['cell_m = 25.0', 'run_speed_mps = 6.0', 'min_land_fraction = 0.93', 'max_stranded = 0.15', 'players = 20000']
for rad, w in [(4500, 120), (3000, 90), (2000, 80), (1200, 60), (700, 45), (400, 30), (200, 20), (100, 15)]:
    P += ['[[phases]]', f'radius_m = {rad}.0', f'wait_s = {w}.0', 'shrink_s = 60.0', 'damage_per_s = 1.0']
open('zone_big_plan.toml', 'w').write('\n'.join(P) + '\n')
# Metroidvania world: 1500 rooms, 40 abilities.
random.seed(5)
N, A = 1500, 40
ab = [f"ab{i}" for i in range(A)]
L = ['start = "r0"', f'goal = "r{N-1}"']
pick = {random.randrange(1, N - 1): a for a in ab}
for i in range(N):
    L += ['[[rooms]]', f'name = "r{i}"']
    if i in pick:
        L.append(f'pickups = ["{pick[i]}"]')
for i in range(1, N):
    j = random.randrange(max(0, i - 30), i)
    L += ['[[edges]]', f'from = "r{j}"', f'to = "r{i}"', f'cost = {random.randint(1, 4)}']
    if random.random() < 0.15:
        L.append(f'requires = ["{random.choice(ab)}"]')
    if random.random() < 0.03:
        L.append('trick = "spore-bounce"')
for k in range(N):
    a, b = random.randrange(N), random.randrange(N)
    L += ['[[edges]]', f'from = "r{a}"', f'to = "r{b}"', f'cost = {random.randint(1, 5)}']
    if random.random() < 0.3:
        L.append(f'requires = ["{random.choice(ab)}"]')
    if random.random() < 0.1:
        L.append('oneway = true')
open('gates_big.toml', 'w').write('\n'.join(L) + '\n')
PY
  )
  touch "$WORK/.generated"
fi

# ---------------------------------------------------------------------------
# Shared runner (same block in every field's bench.sh).
# Each case runs RUNS times; with BASE_BIN set, base and new binaries alternate
# run by run (back to back) and the speedup of the medians is printed.
# Outputs of every run go to $WORK/out-new (and $WORK/out-base) so they can be
# diffed: with BASE_BIN set, the script compares them (timing fields masked).
# ---------------------------------------------------------------------------
RUNS="${RUNS:-5}"
now() { date +%s.%N; }
median() { sort -n | awk '{a[NR]=$1} END{print a[int((NR+1)/2)]}'; }
mask() { sed -E 's#out-(new|base)#OUTDIR#g; s/"(micros|ms)": [0-9.]+/"\1": T/g; s/time +[0-9]+ us/time T us/g; s/[0-9]+ (ms|us)\)/T \1)/g'; }
declare -a CASES=()
case_() { CASES+=("$1"$'\t'"$2"); }
time_one() { # bin out cmd
  local bin="$1" out="$2" cmd="$3" s e
  mkdir -p "$out"
  s=$(now)
  BIN="$bin" OUT="$out" bash -c "$cmd" >"$out/$name.stdout" 2>"$out/$name.stderr" || true
  e=$(now)
  echo "$e - $s" | bc
}
run_all() {
  printf '%-16s %10s %10s %8s\n' case base_s new_s speedup
  for c in "${CASES[@]}"; do
    name="${c%%$'\t'*}"; cmd="${c#*$'\t'}"
    if [[ -n "${ONLY:-}" && ",$ONLY," != *",$name,"* ]]; then continue; fi
    local tb=() tn=()
    for ((r = 0; r < RUNS; r++)); do
      [[ -n "${BASE_BIN:-}" ]] && tb+=("$(time_one "$BASE_BIN" "$WORK/out-base" "$cmd")")
      tn+=("$(time_one "$NEW_BIN" "$WORK/out-new" "$cmd")")
    done
    local mn mb="-" sp="-"
    mn=$(printf '%s\n' "${tn[@]}" | median)
    if [[ -n "${BASE_BIN:-}" ]]; then
      mb=$(printf '%s\n' "${tb[@]}" | median)
      sp=$(echo "scale=2; $mb / $mn" | bc)
    fi
    printf '%-16s %10s %10.3f %7sx\n' "$name" "$([[ $mb == - ]] && echo - || printf '%.3f' "$mb")" "$mn" "$sp"
  done
  if [[ -n "${BASE_BIN:-}" ]]; then
    local bad=0
    while IFS= read -r -d '' a; do
      local rel="${a#"$WORK/out-base/"}" b="$WORK/out-new/${a#"$WORK/out-base/"}"
      if [[ ! -f "$b" ]] || { ! cmp -s "$a" "$b" && ! diff -q <(mask <"$a") <(mask <"$b") >/dev/null; }; then
        echo "OUTPUT DIFFERS: $rel"; bad=1
      fi
    done < <(find "$WORK/out-base" -type f -print0)
    [[ $bad == 0 ]] && echo "outputs identical to base (timings masked)"
  fi
}

W="$WORK"
case_ rhythm   "\$BIN/ga-rhythm $W/rhythm_big.toml --json"
case_ zone     "\$BIN/ga-zone --map $W/zone_big.txt --plan $W/zone_big_plan.toml --seed 3 --json"
case_ gates    "\$BIN/ga-gates $W/gates_big.toml --trick spore-bounce --json"
case_ sports   "\$BIN/ga-sports-sim $F/sports_league_pass.toml --seed 4 --seasons 20000 --json"
case_ survival "\$BIN/ga-survival $F/survival_pass.toml --days 3650 --json"
run_all
