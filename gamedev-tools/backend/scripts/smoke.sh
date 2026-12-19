#!/usr/bin/env bash
# Smoke test: build, then run every be-* tool on passing and failing inputs and
# assert exit codes (0 ok, 1 check failure, 2 usage/IO/parse error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
BIN="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0

# check NAME EXPECTED_EXIT TOOL ARGS...
check() {
    local name="$1" want="$2" tool="$3"
    shift 3
    local got=0
    "$BIN/$tool" "$@" >"$OUT/$name.txt" 2>&1 || got=$?
    if [[ "$got" == "$want" ]]; then
        passed=$((passed + 1))
    else
        failed=$((failed + 1))
        echo "FAILED: $name (expected exit $want, got $got) -> $OUT/$name.txt"
        tail -n 5 "$OUT/$name.txt" | sed 's/^/    /'
    fi
}

TOOLS=(be-inventory be-cloudsave be-leaderboard be-ratelimit-server be-fleet be-sessions be-schema-migrate be-shard be-idempotency be-loadtest be-receipts)
for t in "${TOOLS[@]}"; do
    check "help-$t" 0 "$t" --help
    check "badargs-$t" 2 "$t" --no-such-flag
done

# be-inventory
INV="$FX/inventory.toml"
check inv-ok            0 be-inventory replay "$FX/inventory_ok.jsonl" --config "$INV" --expect "$FX/inventory_snapshot_ok.json" --state-out "$OUT/inventory_state.json"
check inv-json          0 be-inventory replay "$FX/inventory_ok.jsonl" --config "$INV" --json
check inv-bad           1 be-inventory replay "$FX/inventory_bad.jsonl" --config "$INV"
check inv-snapshot-bad  1 be-inventory replay "$FX/inventory_ok.jsonl" --config "$INV" --expect "$FX/inventory_snapshot_bad.json"
check inv-missing       2 be-inventory replay "$FX/missing.jsonl"
check inv-gen           0 be-inventory gen --players 200 --ops 5000 --seed 3 --conflict-rate 0 --overspend-rate 0 --out "$OUT/inv_gen.jsonl"
check inv-gen-replay    0 be-inventory replay "$OUT/inv_gen.jsonl" --config "$OUT/inv_gen.toml"
check inv-gen-dirty     0 be-inventory gen --players 50 --ops 3000 --seed 4 --conflict-rate 0.01 --out "$OUT/inv_dirty.jsonl"
check inv-dirty-replay  1 be-inventory replay "$OUT/inv_dirty.jsonl" --config "$OUT/inv_dirty.toml"
check inv-bench         0 be-inventory bench --players 500 --ops 20000 --iters 1

# be-cloudsave
SAVES=(--base "$FX/save_base.json" --ours "$FX/save_ours.json" --theirs "$FX/save_theirs.json")
check save-merge        0 be-cloudsave merge "${SAVES[@]}" --policy "$FX/save_policy.toml" --out "$OUT/save_merged.json"
check save-merge-strict 1 be-cloudsave merge "${SAVES[@]}" --policy "$FX/save_policy_strict.toml" --json
check save-merge-io     2 be-cloudsave merge --base "$FX/missing.json" --ours "$FX/save_ours.json" --theirs "$FX/save_theirs.json"
check save-sim-merge    0 be-cloudsave sim --devices 5 --steps 3000 --seed 2
check save-sim-lww      1 be-cloudsave sim --devices 5 --steps 3000 --seed 2 --strategy lww
check save-sim-json     0 be-cloudsave sim --devices 3 --steps 500 --offline-rate 0.3 --seed 9 --json

# be-leaderboard
check lb-verify         0 be-leaderboard verify --players 2000 --ops 20000 --seed 5
check lb-bench          0 be-leaderboard bench --players 20000 --ops 50000 --json
check lb-check-ok       0 be-leaderboard check --scores "$FX/lb_scores.csv" --ranks "$FX/lb_ranks_ok.csv"
check lb-check-bad      1 be-leaderboard check --scores "$FX/lb_scores.csv" --ranks "$FX/lb_ranks_bad.csv"
check lb-bad-mix        2 be-leaderboard bench --rank-pct 90 --top-pct 20
check lb-bad-engine     2 be-leaderboard bench --engines btree

# be-ratelimit-server
check rl-sim-bucket     0 be-ratelimit-server sim --algo token-bucket --seed 3
check rl-sim-sliding    0 be-ratelimit-server sim --algo sliding-log --rate 20 --burst 20 --seed 3
check rl-sim-fixed      1 be-ratelimit-server sim --algo fixed-window --rate 20 --burst 20 --seed 3
check rl-bench          0 be-ratelimit-server bench --duration 1 --conns 4 --keys 16 --rate 100 --burst 20 --json
check rl-bench-slo      1 be-ratelimit-server bench --duration 0.5 --conns 4 --slo-p99-ms 0.000001
check rl-bad-duration   2 be-ratelimit-server bench --duration 0

# be-fleet
check fleet-optimize    0 be-fleet optimize "$FX/fleet_ok.toml" --step 0.02
check fleet-sim-ok      0 be-fleet sim "$FX/fleet_ok.toml" --policy predictive --buffer 0.35 --demand-csv "$OUT/fleet_demand.csv"
check fleet-sim-miss    1 be-fleet sim "$FX/fleet_ok.toml" --policy reactive --buffer 0.0
check fleet-impossible  1 be-fleet optimize "$FX/fleet_impossible.toml" --json
check fleet-missing     2 be-fleet sim "$FX/missing.toml"

# be-sessions
check sess-strict       0 be-sessions audit "$FX/session_policy_strict.toml"
check sess-lax          1 be-sessions audit "$FX/session_policy_lax.toml" --json
check sess-log-ok       0 be-sessions validate --policy "$FX/session_policy_strict.toml" "$FX/tokens_ok.jsonl"
check sess-log-bad      1 be-sessions validate --policy "$FX/session_policy_strict.toml" "$FX/tokens_bad.jsonl"
check sess-parse        2 be-sessions audit "$FX/tokens_ok.jsonl"

# be-schema-migrate
check schema-ok         0 be-schema-migrate "$FX/schema_ok.toml"
check schema-strict     1 be-schema-migrate "$FX/schema_ok.toml" --strict
check schema-bad        1 be-schema-migrate "$FX/schema_bad.toml" --json
check schema-parse      2 be-schema-migrate "$FX/save_policy.toml"

# be-shard
check shard-ok          0 be-shard analyze --config "$FX/shards_ok.toml"
check shard-bad         1 be-shard analyze --config "$FX/shards_bad.toml"
check shard-default     0 be-shard analyze --shards 12 --keys 100000 --json
check shard-modulo      1 be-shard analyze --strategy modulo --keys 50000
check shard-bench       0 be-shard bench --lookups 200000
check shard-few-keys    2 be-shard analyze --keys 10

# be-idempotency
check idem-outbox       0 be-idempotency sim --config "$FX/grants_outbox.toml"
check idem-dedup-check  1 be-idempotency sim --config "$FX/grants_dedup_check.toml"
check idem-naive        1 be-idempotency sim --strategy naive --purchases 5000
check idem-compare      0 be-idempotency compare --purchases 5000 --json
check idem-bad-rate     2 be-idempotency sim --dup-rate 0.9

# be-loadtest
check lt-plan-ok        0 be-loadtest plan "$FX/loadtest_ok.toml"
check lt-plan-overload  1 be-loadtest plan "$FX/loadtest_overload.toml" --json
check lt-run-ok         0 be-loadtest run "$FX/loadtest_ok.toml" --duration 1.5
check lt-run-overload   1 be-loadtest run "$FX/loadtest_overload.toml" --duration 1
check lt-parse          2 be-loadtest plan "$FX/schema_ok.toml"

# be-receipts
CAT="$FX/catalog.toml"
check rcpt-ok           0 be-receipts --catalog "$CAT" --receipts "$FX/receipts_ok.jsonl" --grants "$FX/grants_ok.jsonl"
check rcpt-bad          1 be-receipts --catalog "$CAT" --receipts "$FX/receipts_bad.jsonl" --grants "$FX/grants_bad.jsonl" --json
check rcpt-high-only    1 be-receipts --catalog "$CAT" --receipts "$FX/receipts_bad.jsonl" --grants "$FX/grants_bad.jsonl" --fail-on high
check rcpt-bad-sev      2 be-receipts --catalog "$CAT" --receipts "$FX/receipts_ok.jsonl" --grants "$FX/grants_ok.jsonl" --fail-on urgent
check rcpt-parse        2 be-receipts --catalog "$CAT" --receipts "$FX/tokens_ok.jsonl" --grants "$FX/grants_ok.jsonl"

echo "$passed checks passed, $failed failed"
[[ "$failed" == 0 ]]
