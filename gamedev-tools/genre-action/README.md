# genre-action — Genre kits, part 2

These are design and balance aids for action-oriented genres: platformer, metroidvania, fighting,
shooter, battle royale, rhythm, sports, survival/crafting and city-builder. Racing is covered
elsewhere.

This directory is its own Cargo workspace with one package, `gdt-genre-action`. That package has a
library with one module per tool plus `common`, and ten binaries. All fixtures are original content.

## Tools

| Binary | Genre | What it does | Fails (exit 1) when |
|---|---|---|---|
| `ga-jump` | Platformer | Fixed-timestep (60 Hz) jump simulation with gravity, variable-height jump cut, heavier fall gravity, coyote time and air control. Reports apex, tap-jump height, airtime and distance. It then runs a BFS over the standable cells of an ASCII level, using simulated walk-offs and jumps sampled over hold times, run-up speeds and air steering. | The goal `G` cannot be reached from `S`. With `--strict`, it also fails when any ledge is unreachable. |
| `ga-gates` | Metroidvania | Room graph with ability-locked, one-way and trick edges. Computes a progression fixpoint ("spheres"), the required ability order (by banning each ability in turn) and softlocks. It compares runs with tricks enabled against runs without them to find sequence breaks, and plans a greedy collection route to measure backtracking. | The goal is unreachable or a softlock room exists. Optional failures: `--max-leg` (backtracking leg too long) and `--forbid-breaks`. |
| `ga-framedata` | Fighting | Works out on-hit and on-block advantage from startup, active, recovery and stun values. Builds a punish table (fastest punish and highest-damage punish), using a mirror match or `--vs`. Classifies each gap in a string as blockstring, frame trap or interruptible. | A move marked `safe` is punishable, a move marked unsafe is not, a string does not match its `expect`, or a move is past `--max-unsafe`. |
| `ga-ttk` | Shooter (FPS/TPS) | Steps through the discrete shot schedule, including reloads, with damage falloff, headshot rate, pellets, armor absorption and penetration. Reports TTK per range band and sustained DPS. | One weapon is best in more than `--max-share` of the bands, or a weapon is strictly outclassed at every range (Pareto). |
| `ga-recoil` | Shooter | `analyze`: climb, drift, residual after linear compensation, jerk, direction reversals, spread radius and a 0–100 controllability score. `generate`: seeded AR(1) sway with a drift clamp and a minimum-score constraint. Writes CSV output. | Controllability is below `--min-score` or drift is above `--max-drift`. `generate` fails when no seed attempt meets the constraint. |
| `ga-zone` | Battle royale | Seeded nested circles on an ASCII terrain mask. Each center must be on land in the main landmass and each circle must hold enough land. Measures geodesic travel to each circle with a multi-source BFS for seeded player samples, and reports damage per phase. | A fixed center is on impassable terrain, unreachable or not nested; no valid center can be found; or too many players are stranded. |
| `ga-rhythm` | Rhythm | Snaps notes to the BPM/offset grid. Detects duplicates, notes inside holds, jacks that are too fast and chords that need more fingers than one hand has. Rates difficulty from peak and average NPS, stamina windows, jacks and chords. | A note is off-grid, a pattern is impossible, or the declared difficulty is more than the tolerance away from the rating. |
| `ga-sports-sim` | Sports | Simulates double round-robin seasons with Poisson scoring from attack and defense ratings, Elo updates and Monte-Carlo title odds. Reports competitive-balance metrics: Gini of points, Noll-Scully and the HHI of titles. | One team's title odds exceed `--max-title-odds`, or Noll-Scully exceeds its limit. |
| `ga-survival` | Survival/crafting | Needs drain on a fixed 6-minute step, faster at night. Reports time-to-death with no action and runs an obtainability fixpoint over sources and recipes. A seeded greedy survivor gathers, crafts tools and consumes items for N days. | An item can never be obtained, a need can never be restored, the survivor dies, or upkeep takes more than `max_upkeep` of the time. |
| `ga-production` | City-builder/factory | Exact rational solver: target rates give the exact building count per recipe (for example `6/5` gives 2), with byproduct credit, raw inputs, surplus, power and workforce. Also detects cycles. | A recipe cycle exists, raw supply is exceeded, or the power or workforce budget is exceeded. |

Exit codes for every tool: `0` pass, `1` check or balance failure, `2` usage, IO or parse error.
Every tool accepts `--help`, and all of them take `--json`. Tools that use randomness take
`--seed` and are deterministic.

## Examples

```bash
cargo build
B=../target/debug   # shared target dir, set in gamedev-tools/.cargo/config.toml

$B/ga-jump --params fixtures/jump_params.toml --level fixtures/jump_level_pass.txt
$B/ga-gates fixtures/gates_world_pass.toml --trick spore-bounce --forbid-breaks
$B/ga-framedata fixtures/framedata_pass.toml --vs fixtures/framedata_fail.toml
$B/ga-ttk fixtures/ttk_pass.toml --ranges 3,10,25,50,90 --headshot-rate 0.3
$B/ga-recoil analyze fixtures/recoil_pass.csv --compensation 0.8
$B/ga-recoil generate fixtures/recoil_gen.toml --seed 7 --out out/recoil_seed7.csv
$B/ga-zone --map fixtures/zone_map.txt --plan fixtures/zone_plan_pass.toml --seed 3
$B/ga-rhythm fixtures/rhythm_pass.toml --min-jack-ms 80
$B/ga-sports-sim fixtures/sports_league_pass.toml --seed 4 --seasons 1000
$B/ga-survival fixtures/survival_pass.toml --days 14 --seed 2
$B/ga-production fixtures/production_pass.toml --target festival-lantern=10/3 --json
```

## Fixtures

Every tool has at least one passing input and at least one input that should fail:

- `*_pass.*` and `*_fail.*` pairs
- `production_overbudget.toml`
- `recoil_gen_fail.toml`

## Verification

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh     # builds, runs every tool, asserts exit codes, prints "N checks passed"
```

The smoke script writes outputs to `out/`.

## Formats in brief

- **Level** (`ga-jump`): `#` solid, `.` empty, `S` start, `G` goal. Lines starting with `;` are
  comments. Units are tiles.
- **Terrain** (`ga-zone`): `.` land, `~` water, `#` cliff. Centers are given in cell coordinates
  `(col, row)`.
- **Recoil CSV**: `shot,dx,dy`, with per-shot kick deltas in degrees. `dy > 0` is up.
- **Chart notes**: `[time_ms, lane]` for a tap, `[time_ms, lane, length_ms]` for a hold.
- **Rates** (`ga-production`): per minute, written as strings such as `"6"`, `"2.5"` or `"10/3"`.
