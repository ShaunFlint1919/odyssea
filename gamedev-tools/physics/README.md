# gdt-physics: physics command-line tools for game development

Ten deterministic, genre-agnostic physics tools written in Rust. The package is one
Cargo workspace (`gdt-physics`): a library (`src/<tool>.rs` plus a shared `common`
module with vectors, an OBJ loader, a seeded SplitMix64 RNG, FNV state hashing and
diagnostics) and ten binaries in `src/bin/`.

Every tool has `--help`, and most take `--json`. Exit codes are the same for all tools:
**0** ok, **1** validation/check failed, **2** usage, IO or parse error.

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `phys-hull` | 3D quickhull with a vertex budget (greedy farthest point). Reports hull volume, convexity and hull error, and writes the hull as OBJ. With `--decompose` it runs an approximate convex decomposition: it voxelizes the mesh (ray-parity inside test) and splits voxel sets until each part fills its hull ≥ `--min-fill`. | the hull error is above `--max-error` (as a fraction of the bbox diagonal), or there are more parts than `--max-parts` |
| `phys-broadphase` | Benchmarks sweep-and-prune, a uniform hash grid and brute force on scene or generated (`--seed`) 3D AABBs, and checks that all three find the same pair set. | the pair sets differ, a box is inverted or non-finite, or the pair count differs from `--expect-pairs` |
| `phys-sim2d` | Deterministic 2D rigid-body sim (rotating circles and axis-aligned boxes; sequential impulses with friction and restitution; fixed step). `run` writes a state-hash log. `verify` re-runs the scene and compares the hashes bit-exactly (desync checker). | `verify` hits a hash mismatch (it reports the first desynced step), or the scene is invalid |
| `phys-materials` | Validates a material matrix (TOML/JSON): friction/restitution ranges, static ≥ dynamic friction, combine modes (average < min < multiply < max priority), duplicate, unknown and asymmetric pair overrides, and missing pairs (`require_all_pairs`). `--matrix` prints the effective pair table. | there is any error (or any warning with `--strict`) |
| `phys-ragdoll` | Validates ragdoll/joint configs: mass > 0; inertia that is positive, obeys the triangle inequality and is close to the shape estimate; hinge/cone limits; mass ratio across joints; tree topology (one root, no cycles, no multiple parents); collision filters (unknown names, jointed pairs left unfiltered). | there is any error, such as a joint mass ratio above `--max-mass-ratio` (default 10:1) |
| `phys-ccd` | `check`: compares each mover's travel per (sub)step with the combined depth (2r + thickness) of each collider and classifies the pair as safe, push-through or tunnel; prints the max safe speed and the substeps needed. `bench`: Monte-Carlo test bench of exact swept-sphere vs discrete detection, giving the miss rate per substep count. | `check`: a tunnel pair has a mover without `ccd = true` (with `--strict`, push-through pairs fail too). `bench`: the single-step miss rate is above `--max-miss-rate` |
| `phys-ballistics` | Launch-angle solver with gravity and quadratic drag (RK4, fixed step, bisection). Gives the low and high arcs, apex, time of flight and impact speed, plus the closed-form check when there is no drag. `--csv` writes the trajectory. | the target is unreachable, or the time of flight is above `--max-tof` |
| `phys-suspension` | Spring/damper tuner: mass + frequency + damping ratio → k and c. Simulates the step response (overshoot, rise and 2% settling time, compared with theory) and computes the spectral radius of semi-implicit Euler at the game dt. | a corner breaks `max_overshoot` or `max_settle`, or is unstable at the game dt |
| `phys-buoyancy` | Computes submerged volume and center of buoyancy of a closed OBJ hull at given waterlines (clipped triangles → signed tetrahedra against a point on the water plane), and finds the float height for a mass by bisection. | the mesh is open or inverted, the object sinks, or the freeboard is below `--min-freeboard` |
| `phys-stability` | Scans a scene for solver-instability risks: dt, the velocity/position iteration budget, tiny/huge/thin bodies, coordinates far from the origin (f32 precision), travel per step vs size, joint mass ratios, stack height vs iterations, and heavy-on-light stacking. | there is any error (or any warning with `--strict`) |

## Examples

```sh
cd gamedev-tools/physics
cargo build
B=../target/debug

$B/phys-hull fixtures/icosahedron.obj --max-verts 12 --max-error 0.01 --out out/ico_hull.obj
$B/phys-hull fixtures/lshape.obj --decompose --voxels 16 --out out/lshape_parts.obj --json
$B/phys-broadphase --generate 5000 --seed 42 --reps 3
$B/phys-broadphase --scene fixtures/aabbs.json --expect-pairs 5
$B/phys-sim2d run fixtures/sim_scene.json --steps 600 --every 10 --log out/sim.log
$B/phys-sim2d verify fixtures/sim_scene.json --log out/sim.log
$B/phys-materials fixtures/materials.toml --matrix
$B/phys-ragdoll fixtures/ragdoll.json --max-mass-ratio 8
$B/phys-ccd check fixtures/ccd_bad.toml
$B/phys-ccd bench --speed 120 --radius 0.05 --thickness 0.2 --max-substeps 8 --seed 1
$B/phys-ballistics --speed 30 --x 50 --y 5 --drag 0.01 --csv out/trajectory.csv
$B/phys-suspension --mass 350 --freq 1.6 --zeta 0.35 --max-overshoot 35 --game-dt 0.0166667
$B/phys-suspension --config fixtures/suspension.toml --json
$B/phys-buoyancy fixtures/boat.obj --mass 2000 --samples 8
$B/phys-stability fixtures/stability_bad.json --json
```

## Input formats (short)

* **OBJ**: `v` and `f` lines. Polygons are fan-triangulated, and negative and `a/b/c` indices are accepted. Volumes assume outward (CCW) winding.
* **sim2d scene** (JSON/TOML): `gravity`, `dt`, `iterations`, `bodies[{name, shape:{type:circle,radius}|{type:box,half:[w,h]}, pos, vel, angular_velocity, mass (0 = static), restitution, friction}]`.
* **materials**: `default_*_combine`, `require_all_pairs`, `[[material]] name friction static_friction restitution friction_combine restitution_combine`, `[[pair]] a b friction restitution`.
* **ragdoll**: `bodies[{name, mass, inertia?, shape?}]`, `joints[{name, parent, child, type: hinge|cone|ball|fixed, limit|swing|twist}]`, `ignore_collisions[[a,b]]`.
* **ccd**: `timestep`, `substeps`, `[[mover]] name speed radius ccd`, `[[collider]] name thickness`.
* **suspension**: `game_dt`, `[[corner]] name mass frequency damping_ratio max_overshoot? max_settle?`.
* **stability scene**: `solver{dt, velocity_iterations, position_iterations, substeps}`, `bodies[{name, mass, size:[x,y,z], position, velocity, static}]`, `joints[{a,b}]`, `stacks[[bottom..top]]`.

See `fixtures/` for a passing and a failing example of each.

## Verification

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh      # builds, runs every tool on its fixtures, prints "N checks passed"
```

## Notes and limits

* The `sim2d` boxes are axis-aligned and do not rotate (only circles rotate), and there is no warm starting. Hashes are bit-exact for a given binary and platform; they are not guaranteed across compilers or architectures.
* Convex decomposition is approximate. It splits at the midpoint of the longest voxel axis instead of searching for the best cutting plane.
* The hull error is the largest distance of an input vertex outside the hull planes. This is a lower bound on the true Hausdorff distance.
* The buoyancy tool needs closed meshes. It reports open edges and fails on them.
