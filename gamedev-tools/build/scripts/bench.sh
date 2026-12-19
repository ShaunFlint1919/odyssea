#!/usr/bin/env bash
# Reproduces the BENCHMARKS.md workloads: builds with the bench-fast profile,
# generates large inputs into $BENCH_DIR and prints the median wall time of
# $RUNS runs per workload. Set BIN=<dir> to time other binaries (e.g. an
# older build) on the same inputs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${RUNS:-5}"
BENCH_DIR="${BENCH_DIR:-${TMPDIR:-/tmp}/gdt-build-bench}"
mkdir -p "$BENCH_DIR"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET_DIR/bench-fast"
fi
D="$BENCH_DIR"

python3 - "$D" <<'PY'
import json, os, random, sys
d = sys.argv[1]
p = lambda n: os.path.join(d, n)
if not os.path.exists(p("new_novel.bin")):
    random.seed(9)
    parts = []
    for i in range(3000):
        parts.append(random.randbytes(4096) if i % 3 == 0 else (b"asset_%06d:" % i + bytes(range(256)) * 15)[:4096])
    old = b"".join(parts) * 2
    new = bytearray(old)
    for _ in range(400):
        q = random.randrange(len(new) - 5000)
        op = random.random()
        if op < 0.4:
            new[q:q + random.randrange(1, 64)] = random.randbytes(random.randrange(1, 300))
        elif op < 0.7:
            del new[q:q + random.randrange(1, 2000)]
        else:
            new[q:q] = random.randbytes(random.randrange(100, 3000))
    open(p("old.bin"), "wb").write(old)
    open(p("new.bin"), "wb").write(bytes(new))
    random.seed(4)
    open(p("new_novel.bin"), "wb").write(random.randbytes(8_000_000) + old[:4_000_000])
if not os.path.exists(p("big.map")):
    random.seed(21)
    base = 0x140000000
    addr = base + 0x1000
    syms = []
    with open(p("big.map"), "w") as fh:
        fh.write("image odyssey.exe base 0x140000000\n")
        for i in range(200000):
            size = random.randint(0x10, 0x400)
            fh.write("0x%x 0x%04x Ns%d::Func%d(int) obj%d.obj\n" % (addr, size, i % 500, i, i % 300))
            syms.append((addr, size))
            addr += size
    with open(p("big_crashes.log"), "w") as fh:
        for c in range(20000):
            lb = 0x7ff600000000 + random.randrange(1 << 12) * 0x10000
            fh.write("=== CRASH c%d ===\nreason: EXCEPTION_ACCESS_VIOLATION\nload_base: 0x%x\n" % (c, lb))
            for k in range(12):
                a, s = random.choice(syms[:2000] if k < 3 else syms)
                fh.write("#%d 0x%x\n" % (k, a - base + lb + random.randrange(s)))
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
bench "ship-patch make 23 MB, 400 edits" "$BIN/ship-patch" make "$D/old.bin" "$D/new.bin" -o "$D/edit.gdtp"
bench "ship-patch make 23 MB -> 12 MB, 8 MB novel" "$BIN/ship-patch" make "$D/old.bin" "$D/new_novel.bin" -o "$D/novel.gdtp"
bench "ship-patch apply 23 MB" "$BIN/ship-patch" apply "$D/old.bin" "$D/edit.gdtp" -o "$D/applied.bin"
bench "ship-symbolize 20k crashes x 12 frames, 200k symbols" "$BIN/ship-symbolize" "$D/big_crashes.log" -m "$D/big.map" -o "$D/sym.txt"
