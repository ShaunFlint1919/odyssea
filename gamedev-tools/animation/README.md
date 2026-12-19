# gdt-animation

Genre-agnostic animation tooling for game development: ten Rust command-line tools that share one library (`src/lib.rs`). They read BVH, JSON and TOML; write JSON, BVH, CSV and SVG; and print human-readable reports. Most tools also take `--json`.

Exit codes for all tools: **0** ok, **1** validation/check failure, **2** usage/IO/parse error. Linters take `--strict`, which also fails on warnings.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `anim-bvh` | BVH parser/writer. `info` prints the skeleton tree, fps, frames and channel ranges. `convert` goes BVH ↔ JSON clip. `validate` checks the clip. `synth` generates a seeded procedural walk cycle with planted feet (analytic 2-bone leg IK). | `validate` finds NaN/inf values, unparented or duplicate joints, bad parent order, bone-length drift > `--length-tol`, or a bad frame time/size |
| `anim-compress` | Error-bounded keyframe reduction. It runs per-channel Ramer–Douglas–Peucker with tolerances scaled by each joint's downstream reach, then quantizes. It verifies the result in **world space** with FK and tightens tolerances and bits until the bound holds. `decompress` restores a clip. | The world-space `--max-error` cannot be met within `--max-bits` / `--max-iterations` |
| `anim-fsm-lint` | Animation state-machine linter (JSON/TOML). Supports any-state (`"*"`) transitions, typed parameters (float/int/bool/trigger) and exit times. | Missing entry, unknown states/params, wrong operator for a type, contradictory conditions (empty interval), instant transitions, unreachable states, non-looping dead ends, bad blend/exit times |
| `anim-ik` | IK bench with FABRIK and CCD solvers. Supports per-joint cone limits. `solve` writes the solved poses. `bench` solves seeded random targets. | A reachable target does not converge, or bone length or joint limits are violated (`--strict`: unreachable targets also fail) |
| `anim-root-motion` | Extracts root motion (horizontal/vertical/full, plus yaw). Reports speed, peak speed and turn rate. Writes the curve and an in-place clip. Detects foot sliding from contact heights. | A planted foot slides more than `--max-slide` units at speeds above `--slide-speed` |
| `anim-retarget-check` | Validates a bone map (TOML/JSON) between two skeletons (BVH, clip JSON or skeleton JSON). Reports per-segment scale ratios against the median. | Unknown source/target bones, duplicate targets, unmapped required bones, unmapped root, hierarchy-order mismatch, scale outlier > 2× tolerance |
| `anim-blendspace` | 1D/2D blend spaces: Bowyer–Watson Delaunay triangulation and barycentric weights (clamped to the hull outside it). `--at` queries one point; `--grid-out` writes a baked weight grid. | Duplicate samples, bad axes, degenerate (collinear) sets, or holes, meaning grid points outside the sample hull (sliver triangles are warnings) |
| `anim-events` | Event-track linter. Contact curves come either inline or from a BVH via FK (`source` + `contact_joints`). | Events out of range, duplicates (including across the loop seam), missing required events per clip tag, footstep events off contact onsets, contact onsets with no event |
| `anim-tween` | Easing library: the full Penner set (in/out/in-out), `cubic-bezier(x1,y1,x2,y2)`, `spring(k,c,m)` and `steps(n)`. `bake` writes a LUT (JSON/CSV) and `plot` draws ASCII or SVG. | `verify` finds a stored LUT deviating from its easing by more than `--tolerance` |
| `anim-sprite-timeline` | 2D sprite timeline validator. Computes pass and cycle durations for once, loop and ping-pong modes. `--timeline` prints frame start times. | Non-positive durations, frames outside the sheet, missing frames in a declared range, invalid or out-of-range attack windows, windows without hitbox frames, hitbox frames outside every window |

## Examples

```bash
cargo build
B=../target/debug          # shared target dir, see ../.cargo/config.toml

$B/anim-bvh synth -o out/walk.bvh --frames 61 --seed 1
$B/anim-bvh info fixtures/walk.bvh --ranges
$B/anim-bvh validate fixtures/broken.bvh                 # exit 1: NaN + bone drift
$B/anim-bvh convert fixtures/walk.bvh -o out/walk.json

$B/anim-compress compress fixtures/walk.bvh --max-error 0.5 -o out/walk.anim.json
$B/anim-compress decompress out/walk.anim.json -o out/walk_decompressed.bvh

$B/anim-fsm-lint fixtures/locomotion_fsm.json fixtures/broken_fsm.toml

$B/anim-ik solve fixtures/arm_ik.json -o out/ik_solved.json
$B/anim-ik bench fixtures/arm_ik.json --samples 200 --seed 7

$B/anim-root-motion fixtures/walk.bvh --rotation --in-place-out out/walk_inplace.bvh
$B/anim-root-motion fixtures/walk_sliding.bvh            # exit 1: FOOT SLIDING

$B/anim-retarget-check fixtures/walk_to_game.toml --segments

$B/anim-blendspace fixtures/strafe_blendspace.json --at 0.5,0.25 --grid-out out/grid.json

$B/anim-events fixtures/walk_events.json

$B/anim-tween list
$B/anim-tween bake "cubic-bezier(0.25,0.1,0.25,1)" --samples 64 -o out/ease.lut.json
$B/anim-tween plot out-bounce
$B/anim-tween plot "spring(170,12,1)" --svg out/spring.svg
$B/anim-tween verify fixtures/tampered.lut.json          # exit 1

$B/anim-sprite-timeline fixtures/hero_sprites.json --timeline
```

## Formats

- **JSON clip** (shared by every tool that takes a clip; `anim-bvh convert` produces it): `{ name, frame_time, joints: [{ name, parent, offset: [x,y,z], channels: ["Xposition", …, "Zrotation"], end_site? }], frames: [[…]] }`. Frame values follow channel order exactly as in BVH MOTION data, and rotations are in degrees. The convention is Y-up.
- **Compressed clip** (`anim-compress`): skeleton plus one track per channel with `min`, `max`, `bits`, key frame indices and quantized values. Values between keys are linearly interpolated.
- The other inputs are documented by the fixtures in `fixtures/`, and every tool's `--help` describes its flags.

## Fixtures

`walk.bvh` and `walk_sliding.bvh` were generated by `anim-bvh synth`. `broken.bvh` and every `broken_*` / `*_broken*` / `dup_*` / `unreachable_*` / `tampered*` file is a deliberately failing input.

## Checks

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh     # builds, runs every tool on pass/fail fixtures, prints "N checks passed"
```
