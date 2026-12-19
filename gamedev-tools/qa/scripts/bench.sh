#!/usr/bin/env bash
# Reproduces the BENCHMARKS.md workloads: builds with the bench-fast profile,
# generates large inputs into $BENCH_DIR (mostly with the tools' own `gen`
# subcommands) and prints the median wall time of $RUNS runs per workload.
# Set BIN=<dir> to time other binaries (e.g. an older build) on the same inputs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${RUNS:-5}"
BENCH_DIR="${BENCH_DIR:-${TMPDIR:-/tmp}/gdt-qa-bench}"
mkdir -p "$BENCH_DIR"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET_DIR/bench-fast"
fi
D="$BENCH_DIR"
F="$ROOT/fixtures"

[[ -s "$D/heat.csv" ]] || "$BIN/qa-heatmap" gen --sessions 1000 --steps 2000 --trap-deaths 200 --out "$D/heat.csv" >/dev/null
[[ -s "$D/soak.csv" ]] || "$BIN/qa-soak" gen --hours 500 --interval 1 --leak 0.5 --out "$D/soak.csv" >/dev/null
[[ -s "$D/perf_base.json" ]] || "$BIN/qa-perf-regress" gen --samples 20000 --out "$D/perf_base.json" >/dev/null
[[ -s "$D/perf_cand.json" ]] || "$BIN/qa-perf-regress" gen --samples 20000 --slowdown 3 --seed 2 --out "$D/perf_cand.json" >/dev/null
python3 - "$F" "$D" <<'PY'
import json, os, random, sys
F, d = sys.argv[1], sys.argv[2]
if not os.path.exists(os.path.join(d, "crashes.json")):
    random.seed(11)
    base = json.load(open(F + "/crash/nightly_crashes.json")) + json.load(open(F + "/crash/known_crashes.json"))
    out = []
    for i in range(4000):
        c = random.choice(base)
        st = []
        for fr in c["stack"]:
            fr = fr.replace(":847", ":%d" % random.randint(1, 999)).replace("+0x", "+0x%x" % random.randint(1, 4095) + "#")
            fr = fr.split("#")[0] if "#" in fr else fr
            if random.random() < 0.05:
                fr = "game::extra::fn%d" % random.randint(0, 300)
            st.append(fr)
        if random.random() < 0.3:
            st.insert(random.randint(0, len(st)), "game::sys%d::update" % random.randint(0, 50))
        out.append({"id": "c%d" % i, "message": c["message"], "stack": st})
    json.dump(out, open(os.path.join(d, "crashes.json"), "w"), indent=1)
if not os.path.exists(os.path.join(d, "plan_huge.toml")):
    with open(os.path.join(d, "plan_huge.toml"), "w") as fh:
        fh.write("[parameters]\n")
        for p in range(20):
            fh.write("p%d = [%s]\n" % (p, ", ".join('"v%d"' % v for v in range(10))))
        fh.write('\n[[exclude]]\np0 = "v0"\np1 = ["v1","v2"]\n')
PY

median() {
  local ts=() s e
  for ((i = 0; i < RUNS; i++)); do
    s=$(date +%s%N)
    "$@" >/dev/null 2>&1 || true
    e=$(date +%s%N)
    ts+=($(((e - s) / 1000000)))
  done
  printf '%s\n' "${ts[@]}" | sort -n | sed -n "$(((RUNS + 1) / 2))p"
}
printf '%-58s %10s\n' "workload" "median ms"
bench() {
  local label="$1"
  shift
  printf '%-58s %10s\n' "$label" "$(median "$@")"
}
bench "qa-perf-regress compare, 3 metrics x 20000 samples" "$BIN/qa-perf-regress" compare "$D/perf_base.json" "$D/perf_cand.json"
bench "qa-crash-dedup 4000 reports" "$BIN/qa-crash-dedup" "$D/crashes.json"
bench "qa-progression balanced.toml --players 20000" "$BIN/qa-progression" "$F/progression/balanced.toml" --players 20000
bench "qa-testplan gen, 20 params x 10 values" "$BIN/qa-testplan" gen "$D/plan_huge.toml" --out "$D/plan_huge.csv"
bench "qa-heatmap analyze 2M rows + PNG" "$BIN/qa-heatmap" analyze "$D/heat.csv" --bounds 0,0,200,100 --png "$D/heat.png"
bench "qa-soak analyze 1.8M rows" "$BIN/qa-soak" analyze "$D/soak.csv"
