# gdt-ai: game AI tools

Ten command-line tools for game AI work that does not depend on genre. They cover pathfinding, navigation baking, behaviour trees, utility AI, GOAP, flow fields, crowds, perception, influence maps and game-tree search. The workspace has one package (`gdt-ai`): a library with one module per tool plus `common`, and ten `ai-*` binaries.

* Dependencies: clap, serde, serde_json, toml, anyhow, thiserror. It does not use `rand`: a seeded SplitMix64 lives in `common`. `unsafe` is forbidden.
* Exit codes are the same for every tool: **0** ok, **1** a validation or check failed, **2** a usage, IO or parse error.
* Runs are deterministic. Every stochastic tool takes `--seed`. Hot loops reuse their buffers: search state is reset with generation counters, the spatial hash uses linked lists, and the MCTS arena is reused.
* Every tool supports `--json`, and `--help` describes the input formats.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `ai-pathbench` | Runs Dijkstra, A* and Jump Point Search on grids (8- or 4-connected, weighted terrain, MovingAI `.map`). It benchmarks scenario files (start/goal/optimal) and reports expansions and time. | A path is suboptimal or missing, a path is returned for a goal marked unreachable (`"optimal": null`), or a returned path is not walkable. |
| `ai-navgrid` | Bakes clearance (distance-to-wall) maps, walkability for each agent radius, islands (connected components) and a sector region graph with portals. | Any radius has more islands than `--max-islands`, or the `--connect-markers` letters (e.g. `SG`) are not on one island. |
| `ai-bt` | `validate`: finds unknown node types, wrong arity, empty composites, bad ops, unreachable branches (siblings after an always-succeeding/failing child), and blackboard keys that are read but never written. `sim`: runs a deterministic tick simulator against a scripted blackboard timeline. | The tree has validation errors (`--strict` also counts warnings), or the timeline's `expect` status/active-leaf entries do not match. |
| `ai-utility` | Evaluates response curves (linear, quadratic, logistic, logit, constant) and compensated consideration products, then sweeps the input space (exhaustive grid, or seeded sampling when too large). `--at` scores one situation; `--plot` draws curve sparklines. | An action is never chosen (unless it has `allow_never`), one action wins at least `--dominate` of the samples (default 100%), or the definition is malformed (unknown input, empty range). |
| `ai-goap` | Runs a GOAP planner (A* over 64-bit world-state bitsets with an admissible heuristic) on TOML domains. It reports plans, costs, actions that are never applicable and goal facts that nothing produces. | A goal is unreachable or hits the node limit (`--strict` also fails on lint warnings). |
| `ai-flowfield` | Builds an integration field (multi-source Dijkstra over terrain costs) and a direction field. Outputs are ASCII arrows and JSON. It also runs a loop check and an optional walk test with random agents. | Walkable cells cannot reach a goal (unless `--allow-unreachable`), the field has non-descending cells, or simulated agents fail to arrive. |
| `ai-crowd` | Crowd steering: flow-field guidance, separation/alignment/cohesion, wall repulsion and a sampling reciprocal-velocity-obstacle step (simplified RVO). It uses a spatial hash and reports arrivals, throughput, overlap pair-ticks, maximum penetration and stuck agents. | Stuck agents exceed `--max-stuck` (default 0), the arrival fraction is below `--min-arrived` (default 1.0), or overlaps exceed `--max-collisions`. |
| `ai-perception` | Sight cones (FOV + range) with grid line of sight (Amanatides–Woo DDA with corner handling), and hearing that follows path distance around walls scaled by loudness. `test` runs designer cases; `coverage` renders what an observer can see. | Any case's result (`seen` / `heard` / `unnoticed`) differs from `expect`. |
| `ai-influence` | Influence and threat maps: per-team propagation with exponential decay and momentum, ownership, contested cells, frontline size, the safest cell for each team and the most contested cell. Outputs are ASCII and JSON. | An `expect` cell's owner (team / `contested` / `neutral`) does not match. |
| `ai-mcts` | m,n,k games (tic-tac-toe, connect-four with gravity, custom sizes). `solve` runs negamax alpha-beta with an exact transposition table; `match` plays bot against bot (`random`, `mcts:N` UCT, `alphabeta:D`) to check balance. | `solve --expect win/draw/loss` does not match the game-theoretic value, or the match's player 1 score falls outside `--min-p1-score` / `--max-p1-score`. |

## Map format

Map files can be plain ASCII, MovingAI benchmark `.map` files (detected from the `type octile` header), or JSON (`{"rows": [...]}` or `{"costs": [[...]]}`).

* ASCII legend: `.` = cost 1, `,` = 2, `~` = 5, `1`-`9` = that cost; `#` `@` `T` `X` `O` `W` and space are blocked. Any other letter is floor with a **marker**: `S` start, `G` goal, `A` crowd spawn.
* Diagonal moves never cut corners. A move costs the entered tile's cost × 1 or √2.

## Examples

```bash
cd gamedev-tools/ai
cargo build
B=../target/debug          # the gamedev-tools workspaces share ../target

$B/ai-pathbench --scenario fixtures/path_arena.json --repeat 10
$B/ai-pathbench --map fixtures/maps/bench.map --from 2,4 --to 11,7 --json
$B/ai-navgrid fixtures/maps/narrow.txt --radii 0.4,1.0 --max-islands 1 --out-dir out/navgrid
$B/ai-bt validate fixtures/bt_broken.json
$B/ai-bt sim fixtures/bt_guard.json --timeline fixtures/bt_guard_timeline.json
$B/ai-utility fixtures/utility_soldier.toml --plot
$B/ai-utility fixtures/utility_soldier.toml --at health=20,ammo=3,enemy_distance=30
$B/ai-goap fixtures/goap_villager.toml --set has_money=false
$B/ai-flowfield fixtures/maps/arena.txt --agents 200 --seed 3 --field-json out/field.json
$B/ai-crowd fixtures/maps/crowd_ok.txt --agents 40 --seed 2 --params fixtures/crowd_params.toml
$B/ai-perception test fixtures/perception_guards.json
$B/ai-perception coverage fixtures/perception_guards.json --observer east_guard
$B/ai-influence fixtures/influence_skirmish.json --ascii out/influence.txt
$B/ai-mcts solve --game mnk --width 4 --height 4 --k 3 --expect win
$B/ai-mcts match --game c4 --p1 mcts:2000 --p2 alphabeta:4 --games 10 --seed 1
```

## Fixtures

`fixtures/` holds the maps (`maps/`), path scenarios, behaviour trees and timelines, utility and GOAP definitions, perception suites, influence scenarios and crowd parameters. Every validator has at least one failing input: `path_bad.json`, `maps/islands.txt`, `bt_broken.json`, `bt_guard_timeline_bad.json`, `utility_broken.toml`, `utility_dominant.toml`, `goap_broken.toml`, `maps/crowd_trapped.txt`, `perception_bad.json` and `influence_bad.json`.

## Verification

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh        # builds, runs every tool on its fixtures, asserts exit codes; logs in out/
```

## Known limits

* JPS works only on uniform-cost, 8-connected maps. On other maps the benchmark skips it and says so.
* GOAP supports at most 64 facts (one `u64` bitset).
* The crowd model is a sampled RVO approximation, not full ORCA linear programming. Agents spawned on the same tile start out overlapping.
* `ai-mcts` solves exactly only on small boards. Full 7×6 connect-four needs `--depth`.
