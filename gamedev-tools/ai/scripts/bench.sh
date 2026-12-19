#!/usr/bin/env bash
# Reproduces the ai workloads of BENCHMARKS.md.
#
#   scripts/bench.sh                      # time the current tree (bench-fast profile)
#   BASE_BIN=/path/to/old/bench-fast scripts/bench.sh
#                                         # A/B: alternate old/new binaries run by run,
#                                         # print speedups and diff all outputs
#   RUNS=9 ONLY=crowd,mcts_c4 scripts/bench.sh
#
# Inputs are generated (seeded, python3 stdlib only) into $WORK (default: a temp dir).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet --profile bench-fast
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
NEW_BIN="$TARGET/bench-fast"
WORK="${WORK:-$(mktemp -d)}"
mkdir -p "$WORK"
echo "work dir: $WORK"

if [[ ! -f "$WORK/.generated" ]]; then
  (cd "$WORK" && python3 - <<'PY'
import random, json
random.seed(1234)
def rmap(w,h,p,marks=()):
    rows=[]
    for y in range(h):
        rows.append(''.join('#' if random.random()<p else '.' for x in range(w)))
    return rows
# big path map
W,H=512,512
rows=rmap(W,H,0.25)
open('big.txt','w').write('\n'.join(rows)+'\n')
cases=[]
free=[(x,y) for y in range(H) for x in range(W) if rows[y][x]=='.']
for i in range(150):
    a=random.choice(free); b=random.choice(free)
    cases.append({"start":list(a),"goal":list(b),"optimal":None})
json.dump({"map":"big.txt","connectivity":8,"cases":cases},open('path_big.json','w'))
# weighted
rows2=[''.join(random.choice('....,,~#') for x in range(W)) for y in range(H)]
open('bigw.txt','w').write('\n'.join(rows2)+'\n')
free2=[(x,y) for y in range(H) for x in range(W) if rows2[y][x]!='#']
cases=[{"start":list(random.choice(free2)),"goal":list(random.choice(free2)),"optimal":None} for i in range(100)]
json.dump({"map":"bigw.txt","connectivity":8,"cases":cases},open('path_bigw.json','w'))
# navgrid / flowfield map: 1024 sparse walls with G markers
W2,H2=1024,1024
rows3=[list(r) for r in rmap(W2,H2,0.15)]
for (x,y) in [(10,10),(1000,1000),(500,20)]:
    rows3[y][x]='G'
for (x,y) in [(5,5)]: rows3[y][x]='S'
open('nav.txt','w').write('\n'.join(''.join(r) for r in rows3)+'\n')
# crowd map 80x40
cw,ch=80,40
cr=[['#' if x in(0,cw-1) or y in(0,ch-1) else '.' for x in range(cw)] for y in range(ch)]
for y in range(2,38):
    for x in range(2,12): cr[y][x]='A'
for y in range(15,25):
    for x in range(70,77): cr[y][x]='G'
for y in range(5,35):
    if not 17<=y<=22: cr[y][40]='#'
open('crowd.txt','w').write('\n'.join(''.join(r) for r in cr)+'\n')
# influence: 256x256 front map, many units
W3,H3=256,256
rows4=rmap(W3,H3,0.1)
open('front.txt','w').write('\n'.join(rows4)+'\n')
fr=[(x,y) for y in range(H3) for x in range(W3) if rows4[y][x]=='.']
units=[{"team":random.choice(["blue","red","green"]),"pos":list(random.choice(fr)),"strength":random.randint(1,8)} for _ in range(200)]
json.dump({"map":"front.txt","teams":["blue","red","green"],"units":units,"decay":0.05,"momentum":0.7,"iterations":200,"expect":[]},open('influence_big.json','w'))
# perception
W4,H4=200,200
rows5=rmap(W4,H4,0.05)
open('guards.txt','w').write('\n'.join(rows5)+'\n')
fr=[(x,y) for y in range(H4) for x in range(W4) if rows5[y][x]=='.']
obs={f"g{i}":{"pos":list(random.choice(fr)),"facing_deg":random.randint(0,359),"fov_deg":120,"range":60,"hearing":15} for i in range(20)}
cases=[{"name":f"c{i}","observer":f"g{random.randrange(20)}","target":list(random.choice(fr)),"noise":random.choice([0.5,1.0,2.0]),"expect":"unnoticed"} for i in range(3000)]
json.dump({"map":"guards.txt","observers":obs,"cases":cases},open('perception_big.json','w'))
# GOAP domain: 24 facts, 60 random actions, 4 goals.
random.seed(7)
F=[f"f{i}" for i in range(24)]
L=["start = { "+", ".join(f"{f} = false" for f in F)+" }"]
for a in range(60):
    pre=random.sample(F,2); eff=random.sample(F,2)
    L.append("[[actions]]"); L.append(f'name = "a{a}"'); L.append(f"cost = {random.randint(1,5)}")
    L.append("pre = { "+", ".join(f"{p} = {random.choice(['true','false'])}" for p in pre)+" }")
    L.append("effects = { "+", ".join(f"{e} = {random.choice(['true','true','false'])}" for e in eff)+" }")
for g in range(4):
    L.append("[[goals]]"); L.append(f'name = "g{g}"')
    L.append("want = { "+", ".join(f"{w} = true" for w in random.sample(F,8))+" }")
open('goap_big.toml','w').write("\n".join(L)+"\n")
# Utility set: 6 inputs, 12 actions x 3 considerations.
kinds=['linear','quadratic','logistic','logit']
L=[]
for i in range(6): L+= [f"[inputs.in{i}]","min = 0","max = 100"]
for a in range(12):
    L+=["[[actions]]",f'name = "act{a}"',"allow_never = true"]
    for c in random.sample(range(6),3):
        k=random.choice(kinds)
        L+=["[[actions.considerations]]",f'input = "in{c}"',f'curve = "{k}"',f"m = {random.choice([-1,1,2,8,12])}",f"k = {random.choice([0.5,1,2,3])}",f"c = {random.choice([0,0.25,0.5])}",f"b = {random.choice([0,0.1])}"]
open('utility_big.toml','w').write("\n".join(L)+"\n")
PY
  )
  # Fill in the optimal costs (from Dijkstra) so the scenarios pass.
  for s in path_big path_bigw; do
    "$NEW_BIN/ai-pathbench" --scenario "$WORK/$s.json" --algo dijkstra --json >"$WORK/$s.dij.json" || true
    python3 - "$WORK/$s.json" "$WORK/$s.dij.json" <<'PY'
import json, sys
scn = json.load(open(sys.argv[1])); res = json.load(open(sys.argv[2]))
cost = {r["case"]: r["cost"] for r in res["results"]}
for i, c in enumerate(scn["cases"]):
    c["optimal"] = cost[i]
json.dump(scn, open(sys.argv[1], "w"))
PY
  done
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
case_ pathbench      "\$BIN/ai-pathbench --scenario $W/path_big.json --json"
case_ pathbenchw     "\$BIN/ai-pathbench --scenario $W/path_bigw.json --json"
case_ navgrid        "\$BIN/ai-navgrid $W/nav.txt --radii 0.4,1.0,2.0 --out-dir \$OUT/nav --json"
case_ flowfield      "\$BIN/ai-flowfield $W/nav.txt --allow-unreachable --agents 20000 --seed 3 --ascii \$OUT/ff.txt --field-json \$OUT/ff.json --json"
case_ crowd          "\$BIN/ai-crowd $W/crowd.txt --params $ROOT/fixtures/crowd_params.toml --agents 300 --seed 2 --ticks 1500 --min-arrived 0 --max-stuck 1000 --dump \$OUT/crowd.json --json"
case_ influence      "\$BIN/ai-influence $W/influence_big.json --ascii \$OUT/inf.txt --values \$OUT/inf.json --json"
case_ perception     "\$BIN/ai-perception --json test $W/perception_big.json"
case_ mcts_solve     "\$BIN/ai-mcts solve --game mnk --width 4 --height 4 --k 4 --json"
case_ mcts_c4        "\$BIN/ai-mcts solve --game c4 --depth 16 --json"
case_ mcts_match     "\$BIN/ai-mcts match --game c4 --p1 mcts:4000 --p2 mcts:2000 --games 6 --json"
case_ goap           "\$BIN/ai-goap $W/goap_big.toml --max-nodes 400000 --json"
case_ utility        "\$BIN/ai-utility $W/utility_big.toml --steps 13 --max-samples 10000000 --json"
run_all
