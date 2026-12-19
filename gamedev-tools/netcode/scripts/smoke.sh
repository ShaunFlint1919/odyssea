#!/usr/bin/env bash
# Smoke test: build, run every net-* tool on pass and fail fixtures, assert exit codes.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET_DIR/debug"
F="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0

# expect <code> <label> <cmd...>: run cmd, stdout+stderr to out/<label>.txt, assert exit code
expect() {
    local want="$1" label="$2"
    shift 2
    local got=0
    "$@" >"$OUT/$label.txt" 2>&1 || got=$?
    if [[ "$got" == "$want" ]]; then
        passed=$((passed + 1))
        printf '  ok   %-34s exit %s\n' "$label" "$got"
    else
        failed=$((failed + 1))
        printf '  FAIL %-34s exit %s (wanted %s), see out/%s.txt\n' "$label" "$got" "$want" "$label"
    fi
}

echo "== net-rollback"
expect 0 rollback-wifi "$BIN/net-rollback" --frames 1200 --link wifi --seed 3
expect 0 rollback-json "$BIN/net-rollback" --frames 600 --link mobile --json
expect 1 rollback-desync "$BIN/net-rollback" --frames 1200 --link wifi --inject-desync 400
expect 1 rollback-depth "$BIN/net-rollback" --frames 1200 --link bad --max-depth 2
expect 2 rollback-badlink "$BIN/net-rollback" --link nowhere

echo "== net-delta"
expect 0 delta-ok "$BIN/net-delta" "$F/delta_ok.toml"
expect 1 delta-over "$BIN/net-delta" "$F/delta_over_budget.toml"
expect 2 delta-missing "$BIN/net-delta" "$F/does_not_exist.toml"

echo "== net-relevancy"
expect 0 relevancy-ok "$BIN/net-relevancy" "$F/relevancy.toml" --json
expect 1 relevancy-starved "$BIN/net-relevancy" "$F/relevancy_starved.toml"
expect 1 relevancy-grid "$BIN/net-relevancy" "$F/relevancy.toml" --check grid

echo "== net-budget"
expect 0 budget-ok "$BIN/net-budget" "$F/budget.toml"
expect 1 budget-mobile "$BIN/net-budget" "$F/budget_mobile_over.toml" --json
expect 2 budget-parse "$BIN/net-budget" "$F/delta_ok.toml"

echo "== net-clock"
expect 0 clock-ok "$BIN/net-clock"
expect 1 clock-bad "$BIN/net-clock" --link bad --max-offset-error-ms 2
expect 2 clock-usage "$BIN/net-clock" --duration-s 0

echo "== net-lagcomp"
expect 0 lagcomp-ok "$BIN/net-lagcomp" "$F/lagcomp.toml"
expect 1 lagcomp-short "$BIN/net-lagcomp" "$F/lagcomp_short_rewind.toml"

echo "== net-lockstep-diff"
expect 0 lockstep-agree "$BIN/net-lockstep-diff" "$F/lockstep_a.log" "$F/lockstep_b.jsonl" "$F/lockstep_c.log" --ignore wallclock_ms
expect 1 lockstep-desync "$BIN/net-lockstep-diff" "$F/lockstep_a.log" "$F/lockstep_b.jsonl" "$F/lockstep_c_desync.log" --ignore wallclock_ms
expect 1 lockstep-noignore "$BIN/net-lockstep-diff" "$F/lockstep_a.log" "$F/lockstep_b.jsonl" --json
expect 2 lockstep-garbage "$BIN/net-lockstep-diff" "$F/lockstep_a.log" "$F/budget.toml"

echo "== net-reliable"
expect 0 reliable-mobile "$BIN/net-reliable" --link mobile
expect 1 reliable-dedup "$BIN/net-reliable" --link wifi --break-dedup
expect 1 reliable-p99 "$BIN/net-reliable" --link bad --max-p99-ms 150

echo "== net-regions"
expect 0 regions-ok "$BIN/net-regions" "$F/regions.json"
expect 1 regions-k2 "$BIN/net-regions" "$F/regions_k2_fail.json"

echo "== net-fuzz-proto"
expect 0 fuzz-reference "$BIN/net-fuzz-proto" "$F/packet_move.toml" --iterations 20000
expect 1 fuzz-naive "$BIN/net-fuzz-proto" "$F/packet_move.toml" --parser naive --iterations 2000
expect 1 fuzz-oversize "$BIN/net-fuzz-proto" "$F/packet_oversize.toml" --iterations 2000
expect 2 fuzz-bad-schema "$BIN/net-fuzz-proto" "$F/packet_bad_schema.toml"
expect 2 fuzz-nonloopback "$BIN/net-fuzz-proto" "$F/packet_move.toml" --send 8.8.8.8:9
# real sockets on loopback: listener in the background, sender for 1 s
PORT=$((40000 + RANDOM % 20000))
listen_code=0
"$BIN/net-fuzz-proto" "$F/packet_move.toml" --listen "127.0.0.1:$PORT" --duration 3 --min-packets 10 \
    >"$OUT/fuzz-listen.txt" 2>&1 &
LPID=$!
sleep 0.5
expect 0 fuzz-send "$BIN/net-fuzz-proto" "$F/packet_move.toml" --send "127.0.0.1:$PORT" --duration 1 --rate 500
wait "$LPID" || listen_code=$?
if [[ "$listen_code" == 0 ]]; then
    passed=$((passed + 1))
    printf '  ok   %-34s exit 0 (%s)\n' fuzz-listen "$(head -1 "$OUT/fuzz-listen.txt")"
else
    failed=$((failed + 1))
    printf '  FAIL %-34s exit %s, see out/fuzz-listen.txt\n' fuzz-listen "$listen_code"
fi

echo
echo "$passed checks passed, $failed failed"
[[ "$failed" == 0 ]]
