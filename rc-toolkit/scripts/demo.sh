#!/usr/bin/env bash
# End-to-end smoke test: builds the workspace, generates fixtures, and runs
# every tool once on the happy path and once on a failure path, asserting
# exit codes. Used locally and in CI.  Usage: scripts/demo.sh [--release]
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE=debug
CARGO_FLAGS=()
if [[ "${1:-}" == "--release" ]]; then PROFILE=release; CARGO_FLAGS=(--release); fi
BIN="target/$PROFILE"
OUT=out
mkdir -p "$OUT"
PASS=0

step() { printf '\n\033[1;36m▶ %s\033[0m\n' "$*"; }
# expect <code> <cmd...>: run and assert the exit code.
expect() {
  local want=$1; shift
  set +e; "$@"; local got=$?; set -e
  if [[ $got -ne $want ]]; then
    printf '\033[1;31m✗ expected exit %s, got %s: %s\033[0m\n' "$want" "$got" "$*"; exit 1
  fi
  PASS=$((PASS + 1))
}

step "build workspace"
cargo build -q --workspace "${CARGO_FLAGS[@]}"

step "generate fixtures (cargo xtask fixtures)"
cargo run -q -p xtask "${CARGO_FLAGS[@]}" -- fixtures
G=fixtures/generated

step "1. track-compiler: compile 3 tracks, reject the broken one"
for t in harbor_sprint dust_bowl garage_loop; do
  expect 0 "$BIN/track-compiler" --deny-warnings compile "fixtures/tracks/$t.json" -o "$OUT/$t.rctrk"
done
expect 1 "$BIN/track-compiler" validate fixtures/tracks/broken_track.json
expect 0 "$BIN/track-compiler" inspect "$OUT/harbor_sprint.rctrk"

step "2. tuning-validator: clean file passes, broken file fails with codes"
expect 0 "$BIN/tuning-validator" --rules fixtures/config/balance_rules.toml check fixtures/tuning/vehicles.json
expect 1 "$BIN/tuning-validator" check fixtures/tuning/vehicles_broken.json
expect 0 "$BIN/tuning-validator" diff fixtures/tuning/vehicles.json fixtures/tuning/vehicles_broken.json

step "3. asset-packer: full build, then incremental (everything skipped)"
expect 0 "$BIN/asset-packer" --config fixtures/config/packer.toml --force --report-json "$OUT/pack_report.json"
expect 0 "$BIN/asset-packer" --config fixtures/config/packer.toml

step "4. livery-atlas: pack decals/badges/icons/swatches; overflow is detected"
expect 0 "$BIN/livery-atlas" build --config fixtures/config/atlas.toml
expect 1 "$BIN/livery-atlas" build --config fixtures/config/atlas.toml --max-size 256 --max-pages 1 --out "$OUT/atlas_small"

step "5. replay-verifier: honest replays pass, tampered ones fail with ticks"
expect 0 "$BIN/replay-verifier" --track "$OUT/harbor_sprint.rctrk" --tuning fixtures/tuning/vehicles.json --require-finish \
  "$G/replays/harbor_honest.json" "$G/replays/harbor_rival_noisy.json"
expect 1 "$BIN/replay-verifier" --track "$OUT/harbor_sprint.rctrk" --tuning fixtures/tuning/vehicles.json "$G/replays"

step "6. ghost-codec: encode, inspect, check, export, decode round-trip"
expect 0 "$BIN/ghost-codec" encode "$G/replays/harbor_honest.json" --track "$OUT/harbor_sprint.rctrk" \
  --tuning fixtures/tuning/vehicles.json -o "$OUT/harbor_honest.rcgh"
expect 0 "$BIN/ghost-codec" inspect "$OUT/harbor_honest.rcgh"
expect 0 "$BIN/ghost-codec" check "$OUT/harbor_honest.rcgh" --track "$OUT/harbor_sprint.rctrk" --tuning fixtures/tuning/vehicles.json
expect 0 "$BIN/ghost-codec" export "$OUT/harbor_honest.rcgh" --rate 30 -o "$OUT/harbor_playback.csv"
expect 0 "$BIN/ghost-codec" decode "$OUT/harbor_honest.rcgh" -o "$OUT/harbor_roundtrip.json"
expect 0 "$BIN/replay-verifier" --track "$OUT/harbor_sprint.rctrk" --tuning fixtures/tuning/vehicles.json "$OUT/harbor_honest.rcgh"
expect 0 "$BIN/ghost-codec" record --track "$OUT/dust_bowl.rctrk" --tuning fixtures/tuning/vehicles.json \
  --vehicle drift_king --seed 5 -o "$OUT/dust_rival.rcgh"

step "7. perf-collector: analyze session; pool exhaustion gate trips"
expect 0 "$BIN/perf-collector" analyze "$G/perf/session_midrange.jsonl"
expect 3 "$BIN/perf-collector" analyze "$G/perf/session_midrange.jsonl" --fail-on-pool-exhaustion --fail-under-low1 40

step "7b. perf-collector: live UDP ingest"
"$BIN/perf-collector" serve --udp 127.0.0.1:17400 --out-dir "$OUT/perf" --duration-s 4 --report-every 2 > "$OUT/perf_serve.txt" &
SERVE=$!; sleep 0.5
expect 0 "$BIN/perf-collector" synth --frames 2000 --session live-demo --send-udp 127.0.0.1:17400
wait $SERVE; grep -q "session live-demo" "$OUT/perf_serve.txt" && PASS=$((PASS + 1))

step "8. lag-proxy: offline profile simulation + live proxy with probe"
expect 0 "$BIN/lag-proxy" --profiles fixtures/config/lag_profiles.toml presets
expect 0 "$BIN/lag-proxy" simulate --profile congested-mobile --packets 5000
"$BIN/lag-proxy" echo --listen 127.0.0.1:19001 & ECHO=$!
"$BIN/lag-proxy" run --listen 127.0.0.1:19000 --upstream 127.0.0.1:19001 --control 127.0.0.1:19100 \
  --profile 4g-jittery --duration-s 6 2> "$OUT/proxy.log" & PROXY=$!
sleep 0.5
expect 0 "$BIN/lag-proxy" probe --target 127.0.0.1:19000 --count 180 --rate 60
kill $ECHO; wait $PROXY || true

step "9. lobby-matchmaker: simulate population, then live server with bots"
expect 0 "$BIN/lobby-matchmaker" --config fixtures/config/matchmaker.toml simulate --players 400 --arrival-window-s 240 --max-p95-wait-s 30
"$BIN/lobby-matchmaker" --config fixtures/config/matchmaker.toml serve --listen 127.0.0.1:17500 --duration-s 20 2> "$OUT/lobby.log" & LOBBY=$!
sleep 0.5
expect 0 "$BIN/lobby-matchmaker" bots --server 127.0.0.1:17500 --count 12 --timeout-s 25
kill -INT $LOBBY 2>/dev/null || true; wait $LOBBY || true

step "10. bundle-budget: fake web build vs baseline (soft warns, --strict fails CI)"
expect 0 "$BIN/bundle-budget" --config fixtures/config/budget.toml --root "$G/dist" \
  --baseline "$G/dist_baseline.json" --markdown-out "$OUT/budget.md" --write-baseline "$OUT/budget_baseline.json"
expect 1 "$BIN/bundle-budget" --config fixtures/config/budget.toml --root "$G/dist" \
  --baseline "$G/dist_baseline.json" --strict --format json > "$OUT/budget.json"

printf '\n\033[1;32m✓ demo complete: %d checks passed\033[0m\n' "$PASS"
