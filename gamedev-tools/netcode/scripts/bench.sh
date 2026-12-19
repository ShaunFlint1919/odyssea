#!/usr/bin/env bash
# Reproduces the BENCHMARKS.md workloads: builds with the bench-fast profile,
# generates large inputs into $BENCH_DIR and prints the median wall time of
# $RUNS runs per workload. Set BIN=<dir> to time other binaries (e.g. an
# older build) on the same workloads.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${RUNS:-5}"
BENCH_DIR="${BENCH_DIR:-${TMPDIR:-/tmp}/gdt-netcode-bench}"
mkdir -p "$BENCH_DIR"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET_DIR/bench-fast"
fi
D="$BENCH_DIR"
F="$ROOT/fixtures"

sed 's/^entities = .*/entities = 1000/; s/^ticks = .*/ticks = 3000/' "$F/delta_ok.toml" >"$D/delta_big.toml"
cat >"$D/relevancy_big.toml" <<'TOML'
world_size = 4000.0
entities = 2000
clients = 48
ticks = 300
tick_rate = 20.0
view_radius = 300.0
cell_size = 300.0
budget_per_tick = 12
bytes_per_update = 14
speed = 4.0
max_starvation_ticks = 30
TOML
python3 - "$D" <<'PY'
import json, os, random, sys
d = sys.argv[1]
if not os.path.exists(os.path.join(d, "regions_big.json")):
    random.seed(5)
    players = [{"name": "g%d" % i, "lat": random.uniform(-60, 70), "lon": random.uniform(-180, 180),
                "count": random.randint(10, 2000)} for i in range(3000)]
    regions = [{"id": "r%d" % i, "lat": random.uniform(-50, 65), "lon": random.uniform(-180, 180)} for i in range(45)]
    json.dump({"target_rtt_ms": 70, "k": 3, "min_coverage": 0.5, "route_factor": 1.6, "overhead_ms": 12,
               "players": players, "regions": regions}, open(os.path.join(d, "regions_big.json"), "w"))
if not os.path.exists(os.path.join(d, "ls_b.jsonl")):
    random.seed(3)
    n = 300000
    keys = ["total", "physics.bodies", "ai.state", "rng.seed", "net.acks", "anim.pose"]
    rows = [{k: "%08x" % random.getrandbits(32) for k in keys} for _ in range(n)]
    def text(path, desync=None, wall=0):
        with open(path, "w") as fh:
            for f, r in enumerate(rows):
                r = dict(r)
                if desync is not None and f >= desync:
                    r["physics.bodies"] = "deadbeef"
                fh.write("frame=%d %s wallclock_ms=%d\n" % (f, " ".join("%s=%s" % kv for kv in r.items()), 1000 + f * 16 + wall))
    text(os.path.join(d, "ls_a.log"))
    text(os.path.join(d, "ls_c.log"), desync=n - 50, wall=3)
    with open(os.path.join(d, "ls_b.jsonl"), "w") as fh:
        for f, r in enumerate(rows):
            fh.write(json.dumps({"frame": f, "fields": r, "wallclock_ms": 1000 + f * 16 + 7}) + "\n")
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
bench "net-clock --duration-s 20000 (4 links)" "$BIN/net-clock" --duration-s 20000
bench "net-regions 3000 groups x 45 regions, k=3 (exact)" "$BIN/net-regions" "$D/regions_big.json"
bench "net-delta 1000 entities x 3000 ticks" "$BIN/net-delta" "$D/delta_big.toml" --budget-kbps 100000
bench "net-relevancy 2000 entities x 48 clients x 300 ticks" "$BIN/net-relevancy" "$D/relevancy_big.toml"
bench "net-lockstep-diff 3 peers x 300k frames" "$BIN/net-lockstep-diff" "$D/ls_a.log" "$D/ls_b.jsonl" "$D/ls_c.log" --ignore wallclock_ms
bench "net-fuzz-proto packet_move --iterations 2000000" "$BIN/net-fuzz-proto" "$F/packet_move.toml" --iterations 2000000
bench "net-rollback --frames 1000000 --link bad" "$BIN/net-rollback" --frames 1000000 --link bad
