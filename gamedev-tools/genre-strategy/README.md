# gdt-genre-strategy: genre kits, part 1

Ten command-line design and balance aids, one per genre: card games and
deckbuilders, puzzles, match-3, roguelikes, turn-based tactics, 4X strategy,
idle/incremental, tower defense and abstract board games.

Each tool reads a TOML (or JSON) design file, runs a real analysis (exact
probability, regression, search or seeded Monte Carlo) and prints a text or
`--json` report. Every fixture in `fixtures/` is original content.

## Tools

| Binary | Genre | What it does | Fails (exit 1) when |
|---|---|---|---|
| `gs-deck` | Card / deckbuilder | Exact hypergeometric odds for "≥ k cards tagged X by turn T", resource curve, Monte Carlo mulligan rate (bottom-N style) and greedy resource-spend efficiency | Any draw check is below its `min_prob`, the mulligan rate is above `max_rate`, or efficiency is below `min_ratio` |
| `gs-card-balance` | Card / deckbuilder | Huber-robust (IRLS) ridge least squares of cost against attack, health and keywords. Prints the value of each keyword and each card's predicted cost and residual | A card's residual is outside ±`tolerance` (under- or over-costed) |
| `gs-match3` | Match-3 | Generates boards with no starting matches and at least one legal swap, finds hints, simulates cascades with seeded refills and greedy play to estimate the score distribution | Pass rate is outside [`min_pass_rate`, `max_pass_rate`], or a hand-authored board starts with a match or has no legal move |
| `gs-puzzle-solve` | Puzzle (block pushing) | BFS solver on ASCII levels, so the move count is optimal. Prunes with dead-square and 2x2 freeze deadlock detection. Reports moves, pushes, solution string and a difficulty score | Any level is unsolvable or exceeds `--max-states` |
| `gs-roguelike-run` | Roguelike | Seeded parallel runs through floors and rooms with scaling enemies, bosses, rests and a weighted item pool. Reports the win rate, a death-floor histogram and each item's win-rate lift over the median item | Win rate is outside [`min_win_rate`, `max_win_rate`], or an item's excess lift is above `max_item_lift` |
| `gs-tactics` | Turn-based tactics | Grid combat with initiative order, movement, range, hit vs evade and damage minus armor. Monte Carlo over all team pairs, alternating sides, gives a win-rate matrix and the mirror-match side bias | A team's mean win rate is above `dominance`, or a mirror match's side bias is above `side_bias` |
| `gs-techtree` | 4X strategy | Validates the tech tree (duplicates, unknown prerequisites, cycles, unreachable techs, era gating, unknown unlocks, content never unlocked) and the per-era cost growth. Computes the critical research path and the number of turns | Any structural error, or a growth between eras outside [`min_era_growth`, `max_era_growth`] |
| `gs-idle` | Idle / incremental | Event-driven greedy buyer (best payback time) over exponential-cost generators, upgrades and every-N ownership bonuses. Reports the time to each earnings milestone and the prestige cycles | A milestone is not reached, there is a wall (a gap more than `wall_ratio` × the previous one) or a blowout (a gap less than `blowout_ratio` × the previous one), or a prestige cycle stalls |
| `gs-td-waves` | Tower defense | Measures path coverage for each slot and tower, has a greedy damage-per-gold builder spend the gold between waves, and predicts leaks analytically from per-enemy damage and tower capacity. Also gives the required-DPS curve | A wave leaks more than `allowed_leaks` with all gold spent, or lives run out |
| `gs-boardgame` | Abstract board games | Rules engine for placement games (optional gravity) and movement games (step/slide vectors with move and capture modes). Supports custodial capture, k-in-a-row, reach-the-far-row and elimination wins. Seeded random openings are followed by alpha-beta negamax self-play | \|first − second\| win rate is above `max_advantage`, or the draw rate is above `max_draw` |

Exit codes for all tools: `0` ok, `1` check or balance failure, `2` usage,
I/O or parse error.

## Examples

```bash
cargo build
B=../target/debug   # shared target dir, set in gamedev-tools/.cargo/config.toml

$B/gs-deck fixtures/deck_ok.toml --trials 20000 --seed 7
$B/gs-card-balance fixtures/cards_broken.toml --tolerance 1.0
$B/gs-match3 fixtures/match3_ok.toml --trials 500 --json > out/match3.json
$B/gs-puzzle-solve fixtures/puzzle_ok.txt --max-states 500000
$B/gs-roguelike-run fixtures/rogue_op_item.toml --runs 50000 --seed 3
$B/gs-tactics fixtures/tactics_ok.toml --battles 1000
$B/gs-techtree fixtures/techtree_broken.toml
$B/gs-idle fixtures/idle_wall.toml --json
$B/gs-td-waves fixtures/td_ok.toml
$B/gs-boardgame fixtures/board_ford.toml --games 400 --seed 11
```

Puzzle level format: `#` wall, space floor, `.` goal, `$` block, `*` block on
goal, `@` player, `+` player on goal. Levels are separated by blank lines, and
a `; name` line names the level after it. In solutions, `udlr` are walks and
`UDLR` are pushes.

## Fixtures

| Tool | Passing | Failing |
|---|---|---|
| gs-deck | `deck_ok.toml` | `deck_starved.toml` |
| gs-card-balance | `cards_ok.toml` | `cards_broken.toml` |
| gs-match3 | `match3_ok.toml` | `match3_hard.toml`, `match3_badboard.toml` |
| gs-puzzle-solve | `puzzle_ok.txt` | `puzzle_stuck.txt` |
| gs-roguelike-run | `rogue_ok.toml` | `rogue_op_item.toml` |
| gs-tactics | `tactics_ok.toml` | `tactics_broken.toml` |
| gs-techtree | `techtree_ok.toml` | `techtree_broken.toml` |
| gs-idle | `idle_ok.toml` | `idle_wall.toml` |
| gs-td-waves | `td_ok.toml` | `td_impossible.toml` |
| gs-boardgame | `board_ford.toml` | `board_pebbles.toml`, `board_ridge.toml` |

## Determinism

Every stochastic tool takes `--seed`. The RNG is xoshiro256** seeded through
splitmix64 (`src/common.rs`, so no `rand` dependency). Parallel Monte Carlo
(rayon) gives each run or pair its own stream, `Rng::stream(seed, index)`, so
the results do not depend on thread scheduling. Simulation loops reuse buffers
that are allocated once.

## Verify

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings \
  && cargo fmt --all --check && scripts/smoke.sh
```

`scripts/smoke.sh` runs every tool on the passing and failing fixtures, checks
the usage-error exit codes and checks that a seed is reproducible. Its outputs
go to `out/`.
