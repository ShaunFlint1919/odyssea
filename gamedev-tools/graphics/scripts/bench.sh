#!/usr/bin/env bash
# Benchmark the heavy gdt-graphics tools on large synthetic workloads.
#
# Usage: scripts/bench.sh [RUNS] [WORK_DIR] [BIN_DIR] [OUT_DIR]
#   RUNS      runs per workload; the median wall-clock time is reported (default 5)
#   WORK_DIR  where the synthetic inputs live / are generated (default $TMPDIR/gdt-gfx-bench)
#   BIN_DIR   directory with the gfx-* binaries (default: build with --profile bench-fast)
#   OUT_DIR   where outputs and stdout logs go, for byte-for-byte comparison
#             between builds (default WORK_DIR/out)
#
# Inputs (4096² PNGs, 1500-sprite folder, 200k-triangle UV sphere) are made
# by a small Python/numpy/Pillow generator on first use.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNS="${1:-5}"
WORK="${2:-${TMPDIR:-/tmp}/gdt-gfx-bench}"
BIN="${3:-}"
OUT="${4:-$WORK/out}"

if [[ -z "$BIN" ]]; then
  (cd "$ROOT" && cargo build --quiet --profile bench-fast)
  TARGET="$(cd "$ROOT" && cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET/bench-fast"
fi
mkdir -p "$WORK" "$OUT"

if [[ ! -f "$WORK/sphere200k.obj" ]]; then
  echo "generating workloads in $WORK ..."
  python3 -I - "$WORK" <<'PY'
import numpy as np, sys, os
from PIL import Image
W = sys.argv[1]
rng = np.random.default_rng(7)
N = 4096
y, x = np.mgrid[0:N, 0:N].astype(np.float32) / N
r = (x + 0.1*np.sin(y*20)); g = y; b = 0.5 + 0.5*np.sin((x+y)*9)
a = np.clip(0.5 + 0.5*np.sin(x*31)*np.cos(y*27), 0, 1)
img = np.clip(np.stack([r, g, b, a], -1) + rng.random((N, N, 4), dtype=np.float32)*0.06, 0, 1)
Image.fromarray((img*255+0.5).astype(np.uint8), 'RGBA').save(f'{W}/color4k.png')
op = img.copy(); op[..., 3] = 1
Image.fromarray((op*255+0.5).astype(np.uint8), 'RGBA').save(f'{W}/opaque4k.png')
h = np.zeros((N, N), np.float32)
for i in range(40):
    cx, cy, rr, aa = rng.random()*N, rng.random()*N, 50+rng.random()*400, rng.random()
    h += aa*np.exp(-((x*N-cx)**2+(y*N-cy)**2)/(2*rr*rr))
h = np.clip(h*0.6 + rng.random(h.shape)*0.02, 0, 1)
hg = (h*255+0.5).astype(np.uint8)
Image.fromarray(np.stack([hg, hg, hg, np.full_like(hg, 255)], -1), 'RGBA').save(f'{W}/height4k.png')
m = np.zeros((N, N), bool)
for i in range(30):
    cx, cy, rr = 600+rng.random()*(N-1200), 600+rng.random()*(N-1200), 50+rng.random()*350
    d = np.sqrt((x*N-cx)**2+(y*N-cy)**2)
    m |= (d < rr) & (d > rr*0.6)
gm = np.where(m, 255, 0).astype(np.uint8)
Image.fromarray(np.stack([gm, gm, gm, gm], -1), 'RGBA').save(f'{W}/glyph4k.png')
os.makedirs(f'{W}/sprites', exist_ok=True)
for i in range(1500):
    w, hh = int(rng.integers(8, 72)), int(rng.integers(8, 72))
    s = np.zeros((hh, w, 4), np.uint8)
    b = int(rng.integers(0, 4))
    s[b:hh-b, b:w-b, :3] = rng.integers(0, 255, (hh-2*b if hh > 2*b else 0, w-2*b if w > 2*b else 0, 3))
    s[b:hh-b, b:w-b, 3] = 255
    Image.fromarray(s, 'RGBA').save(f'{W}/sprites/s_{i:04d}.png')
    if i % 50 == 0:
        Image.fromarray(s, 'RGBA').save(f'{W}/sprites/s_{i:04d}_dup.png')
n = 316
lines = []
for j in range(n+1):
    th = np.pi * j / n
    for i in range(n+1):
        ph = 2*np.pi*i/n
        lines.append(f"v {np.sin(th)*np.cos(ph):.6f} {np.cos(th):.6f} {np.sin(th)*np.sin(ph):.6f}")
for j in range(n+1):
    for i in range(n+1):
        lines.append(f"vt {i/n*0.98+0.01:.6f} {j/n*0.98+0.01:.6f}")
for j in range(n):
    for i in range(n):
        a = j*(n+1)+i+1; b = a+1; c = a+n+1; d = c+1
        lines.append(f"f {a}/{a} {c}/{c} {d}/{d}")
        lines.append(f"f {a}/{a} {d}/{d} {b}/{b}")
open(f'{W}/sphere200k.obj', 'w').write("\n".join(lines)+"\n")
PY
  cp "$ROOT/fixtures/palette.hex" "$WORK/palette.hex"
  "$BIN/gfx-lut" gen -o "$WORK/warm.cube" --params "$ROOT/fixtures/lut/warm_film.toml" --size 33 >/dev/null
fi

bench() {
  local name="$1"
  shift
  local times=()
  for ((i = 0; i < RUNS; i++)); do
    local t0 t1
    t0=$(date +%s.%N)
    "$@" >"$OUT/$name.stdout" 2>&1 || true
    t1=$(date +%s.%N)
    sed -i "s|$OUT|<OUT>|g" "$OUT/$name.stdout"
    times+=("$(echo "$t1 - $t0" | bc)")
  done
  local med
  med=$(printf '%s\n' "${times[@]}" | sort -n | sed -n "$(((RUNS + 1) / 2))p")
  printf '%-28s median %8.3fs  (runs: %s)\n' "$name" "$med" "${times[*]}"
}

W="$WORK"
bench mipgen-kaiser    "$BIN/gfx-mipgen" "$W/color4k.png" -o "$OUT/mips_k"
bench mipgen-box-cov   "$BIN/gfx-mipgen" "$W/color4k.png" -o "$OUT/mips_b" --filter box --coverage 0.5
bench normal-bake      "$BIN/gfx-normal-bake" bake "$W/height4k.png" -o "$OUT/normal.png" --strength 8
bench normal-check     "$BIN/gfx-normal-bake" check "$OUT/normal.png"
bench sprite-pack      "$BIN/gfx-sprite-pack" pack "$W/sprites" -o "$OUT/atlas.png" --json
bench palette-mc64-fs  "$BIN/gfx-palette" quantize "$W/opaque4k.png" -o "$OUT/quant.png" -c 64
bench palette-fixed-ord "$BIN/gfx-palette" quantize "$W/opaque4k.png" -o "$OUT/quant_fixed.png" --palette "$W/palette.hex" --dither ordered
bench lod-200k         "$BIN/gfx-lod" "$W/sphere200k.obj" -o "$OUT/lod" --json
bench uv-check-200k    "$BIN/gfx-uv-check" "$W/sphere200k.obj" --resolution 4096 --json
bench lut-apply        "$BIN/gfx-lut" apply "$W/warm.cube" "$W/color4k.png" -o "$OUT/graded.png"
bench lut-gen-129      "$BIN/gfx-lut" gen -o "$OUT/big.cube" --params "$ROOT/fixtures/lut/warm_film.toml" --size 129
bench sdf-exact        "$BIN/gfx-sdf" "$W/glyph4k.png" -o "$OUT/sdf.png" --size 1024 --spread 32 --json
bench sdf-8ssedt       "$BIN/gfx-sdf" "$W/glyph4k.png" -o "$OUT/sdf8.png" --method 8ssedt --size 1024 --spread 32 --json
