# gdt-liveops: analytics, live-ops, game economy and monetization tools

There are ten small, deterministic command-line tools for teams running a live game. They are not tied to a genre or an engine. Inputs are plain JSONL, CSV, TOML and JSON.
Every tool has `--help`, and most have `--json`. They share one exit-code convention:

| exit | meaning |
|------|---------|
| 0 | ok, all checks passed |
| 1 | check failure: the input is well-formed but violates a rule |
| 2 | usage, I/O or parse error |

All randomness goes through a seeded xoshiro256** RNG (`--seed`), so runs reproduce byte for byte.

## Tools

| binary | what it does | fails (exit 1) when |
|--------|--------------|---------------------|
| `ops-events` | Validates JSONL telemetry against a TOML schema. It checks envelope and props, types, enums, numeric ranges, accepted schema versions, a PII-field denylist at any depth, the timestamp window, duplicate `event_id`s and per-user out-of-order times. It prints a per-event error summary. `gen` writes a seeded synthetic stream, and `--corrupt N` injects faults into it. | any event is invalid (with `--strict`, warnings also fail) |
| `ops-funnel` | Ordered funnel within a time window from the first step. For each user it keeps the deepest path, retrying later starts. Reports step and overall conversion, drop-off, median time between steps and a bootstrap CI. | overall conversion `< --min-overall`, or any step `< --min-step` |
| `ops-retention` | Day-N cohort retention table by install day, with a bootstrap CI on the first day, plus ARPDAU, ARPPU, payer conversion and session length and frequency. | a `--min DAY=RATE` target is missed or cannot be measured yet |
| `ops-economy` | Agent-based economy simulation. Sources, sinks and converters come from TOML, with compounding growth. Seeded archetypes play Poisson sessions over N days. Reports inflow and outflow, sink ratio, late stock growth, and time-to-afford percentiles for key items. | currency inflating, hoarded (no or weak sink) or dead; an item's median time-to-afford is over `max_days` |
| `ops-loot` | Loot table and gacha transparency check. Flattens nested weighted tables to exact odds and compares them with the published odds. Checks that pity is disclosed. Computes the exact pulls-to-obtain distribution with a Markov DP over soft pity, hard pity, the featured 50/50 and the loss guarantee, then cross-checks it by Monte Carlo. | published item or rarity odds, hard pity or consolidated rate don't match; an item is undisclosed while full disclosure is required; MC disagrees with the exact result |
| `ops-abtest` | `prop` runs a two-proportion z-test and `welch` runs Welch's t-test with a bootstrap CI. `power` gives the sample size and power, `srm` tests for sample-ratio mismatch (χ²), and `peek` checks for peeking using a Pocock threshold calibrated by simulation. | `--require-significant` and the result is not significant; underpowered plan; SRM; a "win" that only exists under naive peeking |
| `ops-calendar` | Live-event calendar checks: overlaps within an exclusive group (local-time events are widened across regions), per-day reward floods with prorated rewards, coverage gaps, maintenance-window conflicts, and timezone rollover hazards (reported as warnings). | any error finding (with `--strict`, warnings also fail) |
| `ops-remote-config` | Typed diff of two remote-config environments: added, removed, changed and type-changed keys. Classifies risk with globs, raises it for large numeric changes, checks for kill switches and plans a staged rollout with hold times. | forbidden type change, removal of a high-risk key, or a missing boolean kill switch |
| `ops-leaderboard` | Leaderboard anomaly detection: robust z-scores (median/MAD) on log score and on score rate, impossible score-per-second rates, and sudden jumps between snapshots. `gen` builds a seeded board with planted cheaters. | any `high` flag (or any flag with `--fail-on medium`) |
| `ops-pricing` | Maps base prices to local price points using the exchange rate × a PPP factor. Rounding uses charm (`x.99`), step (`k·step − 1`) or a store ladder. Tiers are kept strictly increasing. | a price point deviates from its target by more than `max_deviation`, or the ladder runs out of points |

## Player protection

`ops-loot` exists for consumer transparency, not to tune dark patterns. It verifies that the odds and pity rules shown to players match the actual tables. It reports the real expected cost, p90/p99 and worst-case pulls for an item, so designers and auditors can publish honest numbers. A banner with no hard pity reports its worst case as `unbounded`.

## Examples

```bash
cargo build
B=../target/debug       # shared target dir (see ../.cargo/config.toml)

$B/ops-events gen --users 500 --days 35 --seed 1 --out out/events.jsonl
$B/ops-events validate --schema fixtures/events_schema.toml fixtures/events_bad.jsonl
$B/ops-funnel out/events.jsonl --steps install,tutorial_complete,store_open,purchase --window-hours 72 --min-overall 0.02
$B/ops-retention out/events.jsonl --days 1,7,30 --activity-event session_start --min 1=0.35
$B/ops-economy fixtures/economy_ok.toml --seed 3 --csv out/stock.csv
$B/ops-loot fixtures/loot_ok.toml                       # featured item: E=93.4 pulls, worst case 180
$B/ops-loot fixtures/loot_bad.toml                      # misleading disclosure -> exit 1
$B/ops-abtest prop --a-conv 200 --a-n 2000 --b-conv 260 --b-n 2000
$B/ops-abtest welch fixtures/ab_revenue.csv
$B/ops-abtest power --baseline 0.10 --mde 0.02
$B/ops-abtest srm --counts 10000,10600
$B/ops-abtest peek --looks 5 --p-values 0.3,0.04,0.2
$B/ops-calendar fixtures/calendar_bad.toml
$B/ops-remote-config --from fixtures/rc_staging.json --to fixtures/rc_prod_bad.json --rules fixtures/rc_rules.toml
$B/ops-leaderboard scan fixtures/leaderboard_cheaters.csv
$B/ops-pricing fixtures/pricing_ok.toml
```

## Fixtures (`fixtures/`)

| file | used by | expected |
|------|---------|----------|
| `events_schema.toml` | ops-events | schema |
| `events_sample.jsonl` / `events_bad.jsonl` | ops-events, funnel, retention | pass / fail (PII, enum, version, ts, missing field) |
| `economy_ok.toml` / `economy_bad.toml` | ops-economy | pass / fail (inflation, hoarding, dead currency) |
| `loot_ok.toml` / `loot_bad.toml` | ops-loot | pass / fail (published odds and pity mismatch) |
| `ab_revenue.csv` | ops-abtest welch | significant revenue lift |
| `calendar_ok.toml` / `calendar_bad.toml` | ops-calendar | pass / fail |
| `rc_staging.json`, `rc_prod_ok.json` / `rc_prod_bad.json`, `rc_rules.toml` | ops-remote-config | pass / fail |
| `leaderboard_clean.csv` / `leaderboard_cheaters.csv` | ops-leaderboard | pass / fail |
| `pricing_ok.toml` / `pricing_bad.toml` | ops-pricing | pass / fail |

## Layout

- `src/common.rs`: errors (thiserror), seeded RNG, statistics (normal CDF and quantile, χ², Student t via the incomplete beta, bootstrap), ISO-8601 dates.
- `src/cli.rs`: exit-code mapping for the binaries (anyhow).
- `src/<tool>.rs`: one library module per tool, with unit tests. `src/bin/ops-*.rs` holds the thin clap front-ends.
- `scripts/smoke.sh`: builds, runs every tool on passing and failing inputs, asserts exit codes and prints `N checks passed`. Its outputs go to `out/`.
