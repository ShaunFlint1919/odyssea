#!/usr/bin/env bash
# Builds gdt-physics and runs every phys-* tool on its fixtures, asserting exit codes
# (0 = pass, 1 = check failed, 2 = usage/IO/parse error). Outputs go to physics/out/.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/debug"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0
check() {
  local want="$1"
  shift
  local name="$1"
  shift
  local log="$OUT/smoke_$((passed + failed)).log"
  set +e
  "$BIN/$name" "$@" >"$log" 2>&1
  local got=$?
  set -e
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL: $name $* -> exit $got, expected $want (see $log)"
    tail -n 5 "$log" | sed 's/^/    /'
  fi
}

TOOLS=(phys-hull phys-broadphase phys-sim2d phys-materials phys-ragdoll phys-ccd
  phys-ballistics phys-suspension phys-buoyancy phys-stability)
for t in "${TOOLS[@]}"; do
  check 0 "$t" --help
done

# phys-hull
check 0 phys-hull "$FX/cube.obj" --out "$OUT/cube_hull.obj"
check 0 phys-hull "$FX/icosahedron.obj" --json
check 1 phys-hull "$FX/icosahedron.obj" --max-verts 6
check 0 phys-hull "$FX/lshape.obj" --decompose --voxels 8 --out "$OUT/lshape_parts.obj"
check 1 phys-hull "$FX/lshape.obj" --decompose --voxels 8 --max-parts 1
check 2 phys-hull "$FX/flat.obj"
check 2 phys-hull "$FX/does_not_exist.obj"

# phys-broadphase
check 0 phys-broadphase --scene "$FX/aabbs.json" --expect-pairs 5
check 1 phys-broadphase --scene "$FX/aabbs.json" --expect-pairs 4
check 1 phys-broadphase --scene "$FX/aabbs_bad.json"
check 0 phys-broadphase --generate 2000 --seed 7 --json
check 2 phys-broadphase

# phys-sim2d
check 0 phys-sim2d run "$FX/sim_scene.json" --steps 600 --every 10 --log "$OUT/sim.log"
check 0 phys-sim2d verify "$FX/sim_scene.json" --log "$OUT/sim.log"
sed '$ s/ [0-9a-f]*$/ 00000000deadbeef/' "$OUT/sim.log" >"$OUT/sim_tampered.log"
check 1 phys-sim2d verify "$FX/sim_scene.json" --log "$OUT/sim_tampered.log"
check 1 phys-sim2d verify "$FX/sim_scene.json" --log "$FX/sim_desync.log"
check 1 phys-sim2d run "$FX/sim_bad.json"
check 2 phys-sim2d verify "$FX/sim_scene.json" --log "$FX/cube.obj"

# phys-materials
check 0 phys-materials "$FX/materials.toml" --matrix
check 1 phys-materials "$FX/materials_bad.toml" --json
check 2 phys-materials "$FX/aabbs.json"

# phys-ragdoll
check 0 phys-ragdoll "$FX/ragdoll.json"
check 1 phys-ragdoll "$FX/ragdoll.json" --strict
check 1 phys-ragdoll "$FX/ragdoll_bad.json"

# phys-ccd
check 0 phys-ccd check "$FX/ccd.toml"
check 1 phys-ccd check "$FX/ccd_bad.toml" --json
check 0 phys-ccd bench --trials 2000 --json
check 1 phys-ccd bench --trials 2000 --max-miss-rate 0.1

# phys-ballistics
check 0 phys-ballistics --speed 30 --x 50 --y 5 --csv "$OUT/trajectory.csv"
check 0 phys-ballistics --speed 30 --x 50 --drag 0.01 --high --json
check 1 phys-ballistics --speed 30 --x 200 --drag 0.01
check 1 phys-ballistics --speed 60 --x 100 --y -10 --max-tof 1.5
check 2 phys-ballistics --speed -1 --x 10

# phys-suspension
check 0 phys-suspension --config "$FX/suspension.toml"
check 1 phys-suspension --config "$FX/suspension_bad.toml" --json
check 0 phys-suspension --mass 400 --freq 1.5 --zeta 0.5 --max-overshoot 20
check 1 phys-suspension --mass 400 --freq 1.5 --zeta 0.1 --max-overshoot 20

# phys-buoyancy
check 0 phys-buoyancy "$FX/boat.obj" --mass 2000 --samples 4
check 1 phys-buoyancy "$FX/boat.obj" --mass 9000
check 1 phys-buoyancy "$FX/boat.obj" --mass 7000 --min-freeboard 0.2
check 1 phys-buoyancy "$FX/open_hull.obj" --mass 100
check 0 phys-buoyancy "$FX/icosahedron.obj" --up z --mass 5000 --waterline 0 --json

# phys-stability
check 0 phys-stability "$FX/stability_scene.json"
check 1 phys-stability "$FX/stability_bad.json" --json
check 2 phys-stability "$FX/missing.json"

# sanity on outputs
[[ -s "$OUT/cube_hull.obj" && -s "$OUT/lshape_parts.obj" && -s "$OUT/trajectory.csv" ]] &&
  passed=$((passed + 1)) || { failed=$((failed + 1)); echo "FAIL: expected output files missing"; }

if ((failed > 0)); then
  echo "$failed checks FAILED, $passed passed"
  exit 1
fi
echo "$passed checks passed"
