# gdt-world: level design, world building and procedural generation

Ten genre-agnostic command-line tools for building game worlds, written in Rust. Every
generator takes `--seed`, and the same seed always produces byte-identical output.

Exit codes: **0** ok, **1** validation/check failed, **2** usage, IO or parse error.

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `world-terrain` | Builds a heightmap from fBm, ridged or mixed value noise, then applies droplet hydraulic erosion and thermal (talus) erosion. Writes a 16-bit PNG, an optional colour preview and stats (slope histogram, water coverage, sediment moved). | Water coverage falls outside `--min-water`/`--max-water`. |
| `world-dungeon` | Roguelike dungeon: BSP rooms, Kruskal MST corridors plus extra loop corridors, and doors at chokepoints. Writes ASCII and JSON; connectivity is checked by flood fill. | The map is not fully connected, or it has fewer rooms than `--min-rooms`. |
| `world-wfc` | Wave function collapse (simple tiled model) from a TOML tileset with directional adjacency rules. Picks the cell with the lowest weighted entropy, propagates with AC-3, backtracks on contradictions with a bounded snapshot history, and restarts if needed. | No solution is found within the attempt and backtrack budget. |
| `world-scatter` | Bridson Poisson-disk scatter for each layer. Filters by density mask PNG, heightmap slope and height window, and cross-layer clearance (spatial hash). Writes instance JSON with rotation and scale. | A layer places fewer instances than its `min_count`. |
| `world-tilemap-lint` | Validates tilemap JSON: layer size and data-length mismatches, unknown tile ids, collision holes (solid tiles with no collision behind them), border leaks, spawns inside walls, out-of-bounds objects, and objects that cannot be reached. | Any error, or any warning when `--strict` is set. |
| `world-reach` | Progression checker over rooms, doors (one-way allowed), keys and abilities. Searches the full (room, inventory) state space to find unreachable rooms, unobtainable items, keys locked behind themselves, point-of-no-return softlocks, and the minimal item pickup order (0-1 BFS). | Goal unreachable, unreachable rooms, unobtainable or self-locked items, or any softlocked state. |
| `world-chunks` | World-partition streaming planner. For each candidate cell size it derives the load radius from the view distance and computes per-cell memory and object counts, peak resident memory, and the worst-case stream-in on a cell crossing. Oversized objects go to an always-resident layer. Chooses the best valid size. Can synthesise clustered object sets. | No candidate cell size fits the memory and object budgets. |
| `world-spawns` | Multiplayer spawn fairness on an ASCII grid. Builds Dijkstra distance fields (slow terrain costs more) from spawns to objectives and to enemy spawns, plus Voronoi territory share per team. | Objective-distance or territory imbalance is above its threshold, a spawn is too close to an enemy spawn, or an objective cannot be reached. |
| `world-biomes` | Whittaker biome classifier. Temperature comes from latitude, an altitude lapse rate and noise; precipitation comes from noise and altitude; elevation from fBm, with oceans, beaches and alpine zones. Writes a biome PNG, a legend JSON with per-biome fractions, and an ASCII map. | Fewer than `--min-biomes` land biomes each cover at least 1%, or one biome covers more than `--max-fraction`. |
| `world-roads` | River and road networks. Fills depressions with priority-flood, computes D8 flow accumulation to find rivers, places settlements on flat, watered land on the largest landmass, and routes MST links with slope-weighted A* that adds bridge penalties and reuses existing roads. Writes a preview PNG and JSON. | A settlement cannot be connected (slope limits), or fewer settlements than requested could be placed. |

## Build and verify

```bash
cd gamedev-tools/world
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh          # prints "N checks passed"; outputs go to out/
```

Binaries are placed in the shared target directory (`gamedev-tools/target/debug/`).

## Examples

```bash
B=../target/debug

# Eroded 512x512 heightmap with a coloured preview; fail if more than half is water
$B/world-terrain --width 512 --height 512 --seed 42 --noise mixed --droplets 80000 \
  --out out/height.png --preview out/height_preview.png --max-water 0.5

# Dungeon with more loops, written as ASCII + JSON
$B/world-dungeon --width 80 --height 50 --seed 7 --loops 0.3 \
  --ascii out/dungeon.txt --out-json out/dungeon.json

# WFC coastline
$B/world-wfc fixtures/wfc_coast.toml --width 64 --height 32 --seed 3 --ascii out/coast.txt
$B/world-wfc fixtures/wfc_impossible.toml          # exit 1: contradiction

# Foliage scatter on the terrain we just made
$B/world-scatter fixtures/scatter_forest.toml --heightmap out/height.png \
  --vertical-scale 12 --seed 1 -o out/instances.json

# Lint tilemaps (JSON report for CI)
$B/world-tilemap-lint fixtures/tilemap_ok.json fixtures/tilemap_broken.json --json

# Progression / softlock analysis
$B/world-reach fixtures/reach_ok.json        # prints the minimal item order
$B/world-reach fixtures/reach_softlock.json  # exit 1: one-way drop without the rope

# Streaming plan for 5000 synthesized objects
$B/world-chunks fixtures/chunks_ok.json --synthesize 5000 --seed 2

# Spawn fairness
$B/world-spawns fixtures/spawns_fair.txt --max-imbalance 0.05

# Biomes with a legend
$B/world-biomes --width 512 --height 256 --seed 9 -o out/biomes.png --legend out/biomes.json --min-biomes 6

# Rivers + roads on a heightmap
$B/world-roads --heightmap out/height.png --towns 8 --spacing 40 --preview out/roads.png --out-json out/roads.json
```

## Input formats

* **WFC tileset (TOML)**: `[[tile]] name, glyph, weight` and `[[rule]] a, b, dir`. `dir` is
  one of `any | horizontal | vertical | right | down`. Rules are closed symmetrically.
* **Scatter config (TOML)**: `width`, `height`, then `[[layer]]` with `name`,
  `min_distance`, `clearance`, `density`, `mask` (PNG, relative to the config),
  `max_slope`, `min_height`/`max_height`, `min_count` and `scale = [lo, hi]`.
* **Tilemap (JSON)**: `width`, `height`, `tileset[{id,name,solid}]`,
  `layers[{name,width,height,data,collision}]` and `objects[{name,type,x,y,w,h}]`. Objects of
  type `spawn` are checked for walls; tile id 0 means empty.
* **Level graph (JSON)**: `start`, `goal`, `rooms[]`, `edges[{from,to,requires[],oneway}]`
  and `items[{name,room,requires[]}]`.
* **World spec (JSON)**: `bounds [x0,y0,x1,y1]`, `view_distance`,
  `budget{memory_mb,max_cell_memory_mb,max_objects_per_cell}`, `candidate_cells[]`,
  `cell_overhead_kb` and `objects[{name,x,y,radius,memory_kb}]`.
* **Spawn map (ASCII)**: `#` is a wall, `.` floor, `~` slow terrain (cost 3), `A`–`H` are team
  spawns and `O` is an objective.
* **Settlements (JSON)**: `[{name,x,y}]` in heightmap pixels.
