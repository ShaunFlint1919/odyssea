# gdt-security: game security, anti-cheat and fair-play tools

These are genre-agnostic command-line tools for **defending a game's own servers and data**. They cover
server-side detection, validation and hardening. None of them inject into, attack, or evade
anything on another system. Every analysis runs on telemetry, logs and configs that the game server already owns.

- Pure Rust with `#![forbid(unsafe_code)]`. It uses no crypto crates: SHA-256 and HMAC-SHA256 are implemented in
  `src/common.rs` and tested against the FIPS 180-4 and RFC 4231 vectors. MAC checks use a constant-time comparison.
- Every generator and fuzzer is deterministic, and you pass the seed explicitly with `--seed`. The PRNG is xoshiro256** seeded by SplitMix64.
- Exit codes: **0** means clean, **1** means a detection or check failure, **2** means a usage or I/O error. Every tool has `--help`, and the
  analysis commands have `--json`.

## Tools

| Binary | What it does | Core algorithm |
|---|---|---|
| `sec-aim-stats` | Aimbot and aim-assist heuristics over view-angle telemetry. Gives a suspicion score with an explanation. | Reaction-time floor, Fitts'-law time-to-target ratio, peak snap velocity, constant-ratio approach detection (CV of the error ratio), and tracking micro-jitter (RMS of the residual's first difference). A weighted evidence score. Includes a generator for human, snapbot and smoothbot traces (minimum-jerk human model). |
| `sec-speed` | Validates movement against server rules: speed, acceleration, teleports, wall clipping and fly time. | Per-tick kinematics plus an Amanatides–Woo grid traversal of every movement segment, so corner cuts are caught too. Airborne-run tracking and weighted violation scoring. |
| `sec-save-sign` | Signs and verifies save files. Detects tampering, rollback (replay of an older save) and forks. | HMAC-SHA256 over a length-prefixed canonical encoding of the magic, format version, slot, monotonic counter and payload. Keeps a per-slot counter state on the server. |
| `sec-rate-limit` | Simulates rate-limit policies over request logs, finds abusive clients and tunes limits. | Token bucket, sliding log and fixed window per (client, endpoint). A parallel grid search (rayon) maximises the abuse rejection rate while keeping legitimate rejections within a false-positive budget. |
| `sec-economy-audit` | Audits economy transaction logs. | Replays the ledger in time order to find negative balances, mints without a source event or with a reused one, duplicate or phantom item transfers (dupes), and trade rings: an iterative Tarjan SCC over transfers between new accounts, with flow totals. |
| `sec-report-triage` | Triages player reports into a priority queue and detects brigading. | Beta-posterior reporter reliability, one vote per reporter per match, a noisy-OR within each match combined across matches, and a sliding-window burst test using group share and mean reliability. Reports that belong to a brigade are discounted. |
| `sec-config-harden` | Checks server configs against a TOML hardening policy. | Flattens the config to dotted paths and evaluates glob rules (`*`, `**`, `?`) with eq, ne, max, min, required, forbidden, one_of and not_contains. Rules can be scoped by environment. Built-in checks cover placeholder or weak secrets (values are redacted), admin endpoints bound to all interfaces, disabled TLS and plaintext URLs. |
| `sec-input-validate` | Fuzzes a client→server message schema against a model of the server's validator. | Uses boundary, adversarial (NaN, ±inf, i64 extremes, 64 KiB strings, NUL, RTL override, SQL-ish) and seeded random probes, plus white-box probes from the server's whitelists. Each field is classed as validated, partial, unvalidated, overstrict or unbounded-contract. This catches the NaN-passes-range-check bug. |
| `sec-collusion` | Detects win trading and soft-teaming. | An exact Poisson upper tail for pairing frequency against activity-based matchmaking expectations. An exact two-sided binomial test and an alternation ratio on outcomes. Soft-teaming compares opponents' damage per second of proximity with the population rate. |
| `sec-integrity` | Builds signed integrity manifests for game data directories and verifies them. | Parallel streaming SHA-256 per file and a domain-separated Merkle root over (path, size, hash) leaves. The canonical manifest is signed with HMAC-SHA256. Verification reports modified, missing and extra files and rejects forged manifests. |

## Build and check

```bash
cd security
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh          # runs every tool on pass and fail fixtures and prints "N checks passed"
scripts/gen-fixtures.sh   # regenerates the seeded synthetic fixtures
```

Binaries are placed in the shared target directory (`../target/debug/`). Smoke outputs go to `out/smoke/`.

## Example commands

```bash
B=../target/debug F=fixtures

# Aim telemetry: generate bot and human traces, then analyse them (exit 1 means someone was flagged)
$B/sec-aim-stats gen --seed 8 --kinds human,human,snapbot,smoothbot --engagements 10 --out out/aim.json
$B/sec-aim-stats analyze out/aim.json --threshold 0.5

# Movement validation
$B/sec-speed rules > out/rules.toml
$B/sec-speed check $F/moves-cheat.json --rules $F/move-rules.toml --json

# Signed saves with rollback detection
$B/sec-save-sign keygen --seed 42 --out out/test.key        # test key only; use a real secret in production
$B/sec-save-sign sign $F/save-payload.json --key out/test.key --slot slot1 --counter 5 --out out/save5.json
$B/sec-save-sign verify out/save5.json --key out/test.key --state out/counters.json --update-state
$B/sec-save-sign verify $F/save-c4.json --key $F/test.key --state out/counters.json   # rollback, exit 1

# Rate limits: simulate a policy, then tune a new one with zero legitimate rejections
$B/sec-rate-limit policy > out/policy.toml
$B/sec-rate-limit simulate $F/requests-abuse.json --policy out/policy.toml
$B/sec-rate-limit tune $F/requests-abuse.json --max-fp 0 --out out/tuned.toml

# Economy audit
$B/sec-economy-audit gen --seed 10 --exploits dupe,mint,ring,overdraft --out out/ledger.json
$B/sec-economy-audit audit out/ledger.json --new-days 7 --min-ring 3

# Report triage
$B/sec-report-triage triage $F/reports-brigade.json --top 10 --queue-out out/queue.json

# Config hardening
$B/sec-config-harden $F/server-prod-bad.toml --policy $F/hardening-policy.toml --fail-on high

# Input-validation coverage
$B/sec-input-validate --schema $F/messages-schema.toml --validator $F/validator-gaps.toml --seed 1 --random 200

# Collusion
$B/sec-collusion detect $F/matches-collusion.json --alpha 1e-4

# Asset integrity
$B/sec-integrity manifest $F/gamedata --key $F/test.key --out out/manifest.json
$B/sec-integrity verify $F/gamedata --manifest out/manifest.json --key $F/test.key
```

## Fixtures

| File | Pass or fail | Used by |
|---|---|---|
| `aim-legit.json` / `aim-mixed.json` | pass / fail (snapbot and smoothbot) | sec-aim-stats |
| `moves-legit.json` / `moves-cheat.json`, `move-rules.toml` | pass / fail (speedhack, teleport, noclip, fly) | sec-speed |
| `save-c3.json`, `save-c4.json`, `save-tampered.json`, `save-payload.json`, `test.key` | chain passes / rollback and tamper fail | sec-save-sign |
| `requests-legit.json` / `requests-abuse.json`, `ratelimit-policy.toml` | pass / fail (stuffer, spammer, scraper, flooder) | sec-rate-limit |
| `ledger-clean.json` / `ledger-exploits.json` | pass / fail (dupe, mint, ring, overdraft) | sec-economy-audit |
| `reports-normal.json` / `reports-brigade.json` | pass / fail (brigade) | sec-report-triage |
| `server-prod-good.toml` / `server-prod-bad.toml`, `hardening-policy.toml` | pass / fail | sec-config-harden |
| `messages-schema.toml`, `validator-complete.toml` / `validator-gaps.toml` | pass / fail | sec-input-validate |
| `matches-clean.json` / `matches-collusion.json` | pass / fail | sec-collusion |
| `gamedata/`, `gamedata.manifest.json` | pass (the smoke test tampers with a copy to produce the fail case) | sec-integrity |

The synthetic telemetry comes from each tool's seeded `gen` subcommand, so `scripts/gen-fixtures.sh` reproduces it byte for byte.
`test.key` is a deterministic **test** key. Never ship it.

## Limits

These heuristics produce evidence for human review. They do not issue automatic bans. Thresholds are tuned on the synthetic generators and need
recalibrating against real telemetry. `sec-input-validate` checks a *declarative description* of the server validator, not
the validator's code itself. Keep the description generated from, or reviewed against, the real implementation.
