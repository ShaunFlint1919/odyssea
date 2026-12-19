#!/usr/bin/env bash
# Reproduces the BENCHMARKS.md workloads: builds with the bench-fast profile,
# generates large inputs into $BENCH_DIR and prints the median wall time of
# $RUNS runs per workload. Set BIN=<dir> to time other binaries (e.g. an
# older build) on the same workloads.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${RUNS:-5}"
BENCH_DIR="${BENCH_DIR:-${TMPDIR:-/tmp}/gdt-physics-bench}"
mkdir -p "$BENCH_DIR"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET_DIR/bench-fast"
fi

python3 - "$BENCH_DIR" <<'PY'
import json, math, os, random, sys
d = sys.argv[1]
def write_obj(path, vs, fs):
    with open(path, "w") as f:
        for v in vs: f.write("v %.9f %.9f %.9f\n" % v)
        for t in fs: f.write("f %d %d %d\n" % t)
def ellipsoid(path, nu, nv, rx=1.0, ry=0.6, rz=2.0):
    vs = [(0, -ry, 0)]
    for i in range(1, nv):
        th = math.pi * i / nv
        for j in range(nu):
            ph = 2 * math.pi * j / nu
            vs.append((rx*math.sin(th)*math.cos(ph), -ry*math.cos(th), rz*math.sin(th)*math.sin(ph)))
    vs.append((0, ry, 0))
    top = len(vs); fs = []
    for j in range(nu): fs.append((1, 2 + (j + 1) % nu, 2 + j))
    for i in range(nv - 2):
        for j in range(nu):
            a = 2 + i*nu + j; b = 2 + i*nu + (j + 1) % nu
            fs.append((a, b, b + nu)); fs.append((a, b + nu, a + nu))
    base = 2 + (nv - 2) * nu
    for j in range(nu): fs.append((base + j, base + (j + 1) % nu, top))
    write_obj(path, vs, fs)
def torus(path, nu, nv, R=2.0, r=0.6):
    vs = []; fs = []
    for i in range(nu):
        a = 2*math.pi*i/nu
        for j in range(nv):
            b = 2*math.pi*j/nv
            vs.append(((R + r*math.cos(b))*math.cos(a), r*math.sin(b), (R + r*math.cos(b))*math.sin(a)))
    for i in range(nu):
        for j in range(nv):
            a = i*nv + j + 1; b = ((i+1) % nu)*nv + j + 1
            c = ((i+1) % nu)*nv + (j+1) % nv + 1; e = i*nv + (j+1) % nv + 1
            fs.append((a, e, c)); fs.append((a, c, b))
    write_obj(path, vs, fs)
def scene(path, n, seed=1):
    random.seed(seed)
    bodies = [{"name": "ground", "shape": {"type": "box", "half": [60, 0.5]}, "pos": [0, -0.5]},
              {"name": "wl", "shape": {"type": "box", "half": [0.5, 40]}, "pos": [-60, 20]},
              {"name": "wr", "shape": {"type": "box", "half": [0.5, 40]}, "pos": [60, 20]}]
    for k in range(n):
        x = -55 + (k % 100)*1.1 + random.uniform(-0.05, 0.05); y = 1 + (k // 100)*1.1
        if k % 3 == 0:
            bodies.append({"name": "b%d" % k, "shape": {"type": "box", "half": [0.4, 0.4]}, "pos": [x, y], "mass": 1.5, "friction": 0.6})
        else:
            bodies.append({"name": "c%d" % k, "shape": {"type": "circle", "radius": 0.45}, "pos": [x, y],
                           "vel": [random.uniform(-1, 1), 0], "mass": 1, "restitution": 0.3})
    json.dump({"gravity": [0, -9.81], "dt": 1/60, "iterations": 10, "bodies": bodies}, open(path, "w"))
if not os.path.exists(os.path.join(d, "ellipsoid.obj")): ellipsoid(os.path.join(d, "ellipsoid.obj"), 400, 200)
if not os.path.exists(os.path.join(d, "torus.obj")): torus(os.path.join(d, "torus.obj"), 96, 48)
if not os.path.exists(os.path.join(d, "scene_1500.json")): scene(os.path.join(d, "scene_1500.json"), 1500)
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

D="$BENCH_DIR"
printf '%-58s %10s\n' "workload" "median ms"
bench() {
  local label="$1"
  shift
  printf '%-58s %10s\n' "$label" "$(median "$@")"
}
bench "phys-sim2d run 1503 bodies, 300 steps" "$BIN/phys-sim2d" run "$D/scene_1500.json" --steps 300 --log /dev/null
bench "phys-broadphase --generate 200000 --reps 1 (sap+grid)" "$BIN/phys-broadphase" --generate 200000 --reps 1 --brute-limit 0
bench "phys-broadphase --generate 20000 --reps 1 (all three)" "$BIN/phys-broadphase" --generate 20000 --reps 1
bench "phys-hull torus --decompose --voxels 40" "$BIN/phys-hull" "$D/torus.obj" --decompose --voxels 40 --max-parts 100
bench "phys-hull ellipsoid (80k verts) --max-verts 500" "$BIN/phys-hull" "$D/ellipsoid.obj" --max-verts 500
bench "phys-buoyancy ellipsoid (160k tris) --samples 1000" "$BIN/phys-buoyancy" "$D/ellipsoid.obj" --mass 2000 --samples 1000
bench "phys-ccd bench --trials 2000000 --max-substeps 8" "$BIN/phys-ccd" bench --trials 2000000 --max-substeps 8
bench "phys-ballistics --speed 30 --x 50 --drag 0.01" "$BIN/phys-ballistics" --speed 30 --x 50 --drag 0.01
