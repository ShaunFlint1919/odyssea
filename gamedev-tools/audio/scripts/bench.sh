#!/usr/bin/env bash
# Reproduces the audio workloads of BENCHMARKS.md.
#
#   scripts/bench.sh                      # time the current tree (bench-fast profile)
#   BASE_BIN=/path/to/old/bench-fast scripts/bench.sh
#                                         # A/B: alternate old/new binaries run by run,
#                                         # print speedups and diff all outputs
#   RUNS=9 ONLY=loudness,loop_finder scripts/bench.sh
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
  echo "generating inputs (pure python, takes ~30 s)..."
  (cd "$WORK" && python3 - <<'PY'
import math, random, struct, wave
from array import array
SR = 44100
random.seed(5)
def save(name, samples, ch):
    a = array('h', (int(round(max(-1.0, min(1.0, s)) * 32767)) for s in samples))
    w = wave.open(name, 'wb'); w.setnchannels(ch); w.setsampwidth(2); w.setframerate(SR)
    w.writeframes(a.tobytes()); w.close()
# 3 min stereo "music": 124 BPM decaying kicks + a chord pad + noise.
def music():
    beat = 60 / 124
    tw = 2 * math.pi
    for i in range(180 * SR):
        t = i / SR
        kick = math.sin(tw * 60 * t) * math.exp(-(t % beat) * 25) * 0.6
        pad = 0.15 * (math.sin(tw * 220 * t) + math.sin(tw * 277.18 * t) + math.sin(tw * 329.6 * t))
        yield kick + pad + (random.random() - 0.5) * 0.06
        yield kick + pad * 0.9 + (random.random() - 0.5) * 0.06
save('music.wav', music(), 2)
# 30 s mono two-tone drone (loop finding).
save('drone.wav', (0.3 * math.sin(2 * math.pi * 110 * i / SR) + 0.1 * math.sin(2 * math.pi * 165 * i / SR)
                   for i in range(30 * SR)), 1)
# 45 s stereo "voice" with 2 s lead-in, 3 s tail and a DC offset (trim).
def padded():
    for i in range(45 * SR):
        x = 0.0
        if 2 * SR <= i < 42 * SR:
            x = 0.4 * math.sin(2 * math.pi * 300 * i / SR) * random.random()
        x += 0.01
        yield x
        yield x
save('padded.wav', padded(), 2)
# Bank manifest: 12 long sounds.
L = ['[bank]', 'name = "big"', 'compress = true', 'format = "pcm16"', 'sample_rate = 44100',
     'max_duration_s = 400.0']
random.seed(3)
for i in range(12):
    f = random.choice(['drone.wav', 'padded.wav', 'music.wav'])
    L += ['[[sound]]', f'id = "s/{i}"', f'file = "{f}"', f'volume_db = {random.choice([-3.0, 0.0, -6.0])}']
    if i % 3 == 0:
        L.append('loop = true')
open('bank.toml', 'w').write('\n'.join(L) + '\n')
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
case_ loudness_measure "\$BIN/aud-loudness measure $W/music.wav $W/padded.wav --json"
case_ loudness_norm    "\$BIN/aud-loudness normalize $W/music.wav -o \$OUT/music_norm.wav --target -14"
case_ loop_finder      "\$BIN/aud-loop-finder $W/drone.wav --min-len 1 --max-candidates 1500 --top 5 --meta \$OUT/loop.json --write \$OUT/loop.wav"
case_ tempo            "\$BIN/aud-tempo $W/music.wav --grid \$OUT/grid.json --json"
case_ bank_pack        "\$BIN/aud-bank pack $W/bank.toml -o \$OUT/big.gdtbank"
case_ bank_verify      "\$BIN/aud-bank verify \$OUT/big.gdtbank"
case_ bank_extract     "\$BIN/aud-bank extract \$OUT/big.gdtbank -o \$OUT/bank_x"
case_ trim             "\$BIN/aud-trim $W/padded.wav -o \$OUT/trimmed.wav --json"
case_ adpcm_roundtrip  "\$BIN/aud-adpcm roundtrip $W/music.wav $W/drone.wav --json"
case_ synth_long       "\$BIN/aud-sfx-synth --preset explosion --seed 3 --repeat 600 --bpm 140 -o \$OUT/expl.wav --json"
run_all
