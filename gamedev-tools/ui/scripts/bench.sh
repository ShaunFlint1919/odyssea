#!/usr/bin/env bash
# Reproduces the ui workloads of BENCHMARKS.md.
#
#   scripts/bench.sh                      # time the current tree (bench-fast profile)
#   BASE_BIN=/path/to/old/bench-fast scripts/bench.sh
#                                         # A/B: alternate old/new binaries run by run,
#                                         # print speedups and diff all outputs
#   RUNS=9 ONLY=text_fit,cvd_noise scripts/bench.sh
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
FX="$ROOT/fixtures"

if [[ ! -f "$WORK/.generated" ]]; then
  (cd "$WORK" && python3 - <<'PY'
import json, random, struct, zlib
random.seed(9)
words = "the quick brown fox jumps over lazy dog press button to continue your journey lantern harbour ember tide quest reward inventory".split()
fr = "le rapide renard brun saute par dessus chien paresseux appuyez sur bouton pour continuer votre voyage lanterne".split()
ja = "日本語 の テキスト を 表示 します ボタン 押して 続ける 冒険 宝物 灯台".split()
def sent(ws, n):
    return ' '.join(random.choice(ws) for _ in range(n))
# 30k-key string tables (en / fr / ja) with placeholders and length limits.
N = 30000
en, frd, jad, lim = {}, {}, {}, {}
for i in range(N):
    k = f"sec{i//100}.key{i}"
    ph = random.choice(['', ' {name}', ' {count}', ' %d', ' <b>x</b>'])
    en[k] = sent(words, random.randint(2, 12)) + ph
    frd[k] = sent(fr, random.randint(2, 14)) + ph
    jad[k] = sent(ja, random.randint(2, 10)) + ph
    if i % 3 == 0:
        lim[k] = random.randint(20, 120)
for name, d in [('en', en), ('fr', frd), ('ja', jad)]:
    json.dump(d, open(f'{name}.json', 'w'), ensure_ascii=False, indent=1)
json.dump(lim, open('limits.json', 'w'))
# 10k widgets for ui-text-fit.
wid = [{"id": f"w{i}", "key": f"sec{i//100}.key{i}", "width": random.choice([200, 300, 420]),
        "height": random.choice([48, 96]), "font_size": 20, "min_font_size": 12,
        "max_lines": random.choice([1, 2, 3]), "padding": 6} for i in range(0, N, 3)]
json.dump({"default_font_size": 18, "samples": {"name": "Maximilian", "count": "30"}, "widgets": wid},
          open('layout.json', 'w'))
# 20k subtitle cues.
def ts(ms):
    return f"{ms//3600000:02}:{ms//60000%60:02}:{ms//1000%60:02},{ms%1000:03}"
L, t = [], 500
for i in range(1, 20001):
    d = random.randint(800, 4000)
    L += [str(i), f"{ts(t)} --> {ts(t+d)}", sent(words, random.randint(3, 9)), sent(words, random.randint(0, 6)) or "x", ""]
    t += d + random.randint(-100, 400)
open('subs.srt', 'w').write('\n'.join(L))
# 3000x3000 PNGs: RGBA noise (worst case: ~all colours unique) and a blocky "screenshot".
def png(name, w, h, rows):
    def chunk(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    raw = b''.join(b'\x00' + r for r in rows)
    open(name, 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
                           + chunk(b'IDAT', zlib.compress(raw, 6)) + chunk(b'IEND', b''))
W = H = 3000
def noise_row():
    b = bytearray(random.randbytes(4 * W))
    b[3::4] = b'\xff' * W
    return bytes(b)
png('noise.png', W, H, (noise_row() for _ in range(H)))
def shot_row(y):
    return b''.join(bytes(((x // 40 * 13) % 256, (y // 40 * 29) % 256, ((x + y) // 100 * 7) % 256, 255))
                    for x in range(W))
png('shot.png', W, H, (shot_row(y) for y in range(H)))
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
case_ text_fit       "\$BIN/ui-text-fit --layout $W/layout.json --metrics $FX/fit/metrics.json $W/en.json $W/fr.json $W/ja.json --json"
case_ text_fit_font  "\$BIN/ui-text-fit --layout $W/layout.json --font $FX/fonts/latin.ttf $W/en.json $W/fr.json --json"
case_ cvd_noise      "\$BIN/ui-contrast simulate $W/noise.png --out \$OUT/cvd_noise"
case_ cvd_shot       "\$BIN/ui-contrast simulate $W/shot.png --out \$OUT/cvd_shot"
case_ glyphs         "\$BIN/ui-glyphs check --font $FX/fonts/latin.ttf --font $FX/fonts/cjk.ttf $W/en.json $W/fr.json $W/ja.json --json"
case_ loc_check      "\$BIN/ui-loc-check --source $W/en.json --limits $W/limits.json $W/fr.json $W/ja.json --json"
case_ pseudo_loc     "\$BIN/ui-pseudo-loc table $W/en.json --out \$OUT/en.pseudo.json"
case_ subtitles_fix  "\$BIN/ui-subtitles --fix --max-shift 1500 --out \$OUT/subs.fixed.vtt $W/subs.srt"
run_all
