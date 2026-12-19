# esports — tournament, ranking, spectating and replay tools

Ten genre-agnostic command-line tools for competitive play: bracket and league
formats, rating systems, seeding and ladder simulation, broadcast safety, replay
indexing, stats and schedules. They are written in Rust (workspace package
`gdt-esports`, one library module per tool, binaries in `src/bin/`).

Every tool:

* has `--help` and `--json`, and most have `--out FILE`;
* exits **0** when everything is OK, **1** when a check fails, and **2** on a
  usage, IO or parse error;
* is deterministic: anything random takes `--seed`, and the same seed gives
  byte-identical output. Monte Carlo trials use per-trial RNG streams, so the
  results do not depend on evaluation order or thread count.

| tool | what it does | algorithm | fails (exit 1) when |
|---|---|---|---|
| `esp-bracket` | single/double elimination bracket generator, result advancement, placements, ASCII/JSON rendering | standard seeding (1 vs N, balanced halves), byes to top seeds, a winners/losers match graph with reversed drop-ins and a grand-final reset | results are inconsistent (wrong winner, result for a bye or an undecided match, duplicates), or an exported structure is broken (seed placed twice or never, winner routed twice, dangling matches) |
| `esp-swiss` | Swiss pairing (`pair`), tiebreak standings, history check, Elo-based simulation | score groups with top-half vs bottom-half preference, ordered backtracking (no rematches, absolute side constraints), floats, byes to the lowest-ranked player without a bye; Buchholz, cut-1, Sonneborn–Berger, OMW% | rematches, double-booked players, unknown players, 3 same-side rounds in a row or side imbalance > 2, second byes, or no legal pairing exists |
| `esp-roundrobin` | round-robin scheduler (single or double), venues/time slots, rest days, unavailability; checks any schedule | canonical circle-method 1-factorisation (minimum n−2 breaks), mirrored legs, local search with restarts over round order and leg flips, greedy slot/venue assignment | pairs meet the wrong number of times, home/away legs are unbalanced, a team plays twice in a round, rest is too short, a venue is double-booked, a slot is over capacity, a team plays while unavailable, or a home/away run is too long |
| `esp-rating` | compares Elo, Glicko-2 and a TrueSkill-style team update on one history; synthetic histories with hidden skill | predict before update; Glicko-2 rating periods with composite team opponents (Illinois volatility solver); Gaussian team update with v/w functions and a draw margin; log loss, Brier, accuracy, calibration buckets, ECE, Spearman vs hidden skill | the history is malformed, or the best system misses `--max-logloss` / `--max-ece` |
| `esp-seeding` | seeding fairness: odds of winning the title, reaching the final and the top 4 per team, under standard, random, protected and given seedings | Monte Carlo of single elimination with best-of-N series probabilities from Elo; monotonicity test with a 3-standard-error margin; rank correlation; shift versus a random draw | `--check` and a stronger team has a clearly lower title chance than a weaker one |
| `esp-ladder` | ranked ladder design: hidden MMR mapped to visible tiers, divisions and points; season simulation | Elo MMR with a placement K, nearest-MMR queue pairing, MMR-adjusted point gains, promotion, demotion protection, inactivity decay; independent seeded season replicas | the population share of any tier misses its `target_pct` by more than `tolerance_pct` |
| `esp-spectator-delay` | broadcast delay planner and anti-ghosting check per feed (main stream, overlays, caster tools) | for each private event: the time its information stops being actionable (kind window, round end, in-game reveal); delay required per feed; what-if delay | any feed shows hidden information while the opponents could still act on it, or the log is malformed |
| `esp-replay-index` | replay timeline indexer: win-probability curve, fights, highlights, chapters, a highlight reel within a time budget | logistic win-probability model on kill and objective leads scaled by game time; multi-kill chains, team wipes, last-alive clutches, windowed swing maxima, comebacks; greedy reel packing with merging | the stream is invalid: events out of order, unknown players, teamkills, a dead player acting, a player dying twice |
| `esp-stats` | player and team stat aggregation, side balance, CSV/Markdown/text leaderboards | rates per 10 minutes, a generic KDA with a seeded bootstrap interval, Wilson intervals for win rate by team, map and side | the data is invalid, or `--check-balance` and a map/side win-rate interval excludes 50 % |
| `esp-schedule-check` | broadcast schedule validator, with an optional greedy fixer | pairwise overlap tests (stream changeover, team double-booking, turnaround), daily caps, regional local-time viewing windows that may run past midnight; earliest-fit re-slotting across streams | any error (`--strict`: any viewing-window warning too) |

## Examples

```bash
cargo build --release
B=../target/release   # the gamedev-tools workspaces share one target dir

# Brackets
$B/esp-bracket --event fixtures/bracket_cup.toml --results fixtures/bracket_cup_results.json
$B/esp-bracket --event fixtures/bracket_open.json --format double --export out/structure.json
$B/esp-bracket --check out/structure.json

# Swiss
$B/esp-swiss pair fixtures/swiss_round3.json
$B/esp-swiss standings fixtures/swiss_round3.json --json
$B/esp-swiss simulate fixtures/swiss_players.json --rounds 6 --seed 4

# League schedule
$B/esp-roundrobin fixtures/rr_league.toml --seed 4 --save out/schedule.json
$B/esp-roundrobin fixtures/rr_league.toml --check out/schedule.json

# Ratings
$B/esp-rating --history fixtures/rating_duels.json --max-logloss 0.65
$B/esp-rating --synthetic 60,5,4000 --per-period 80 --warmup 500 --seed 11

# Seeding fairness and ladder design
$B/esp-seeding fixtures/seeding_field.json --methods standard,random,protected,given --trials 200000 --check
$B/esp-ladder fixtures/ladder_season.toml --replicas 8 --seed 3

# Broadcast safety and schedules
$B/esp-spectator-delay --log fixtures/spectator_leaky.json
$B/esp-spectator-delay --log fixtures/spectator_match.json --delay 60     # what-if
$B/esp-schedule-check fixtures/schedule_broken.toml --fix --strict --save out/fixed.json

# Replays and stats
$B/esp-replay-index --stream fixtures/replay_match.json --reel 90 --chapters out/chapters.txt
$B/esp-stats --data fixtures/stats_season.json --metric kills_p10 --format md --leaderboard out/lb.md
```

## Fixtures

`fixtures/` holds one passing input and at least one failing input per checker.
Every team, player and event name in them is invented. Some fixtures were made
by the tools' own seeded generators (`--save`).

| tool | passing | failing |
|---|---|---|
| esp-bracket | `bracket_cup.toml` + `bracket_cup_results.json`, `bracket_open.json` | `bracket_cup_bad_results.json`, `bracket_broken.json` |
| esp-swiss | `swiss_players.json`, `swiss_round3.json` | `swiss_bad.json` |
| esp-roundrobin | `rr_league.toml` | `rr_bad_schedule.json` |
| esp-rating | `rating_duels.json` | `rating_bad.json` (or `--max-logloss 0.4`) |
| esp-seeding | `seeding_field.json` | `seeding_unfair.json` |
| esp-ladder | `ladder_season.toml` | `ladder_flat_targets.toml` |
| esp-spectator-delay | `spectator_match.json` | `spectator_leaky.json` |
| esp-replay-index | `replay_match.json` | `replay_corrupt.json` |
| esp-stats | `stats_season.json` | `stats_invalid.json` |
| esp-schedule-check | `schedule_weekend.toml` | `schedule_broken.toml` |

## Checks

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh       # runs every tool and asserts exit codes and determinism; logs in out/
scripts/bench.sh       # Monte Carlo benchmarks (see BENCHMARKS.md)
```
