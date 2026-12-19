#!/usr/bin/env bash
# Smoke test: build, run every sec-* tool on passing and failing inputs and
# assert the exit-code contract (0 clean, 1 detection, 2 usage/IO error).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --quiet
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
B="$TARGET/debug"
F=fixtures
O=out/smoke
rm -rf "$O"
mkdir -p "$O"

pass=0
fail=0
# expect <code> <description> <cmd...>
expect() {
  local want=$1 desc=$2
  shift 2
  local log="$O/$(printf "%s" "$desc" | tr -c 'A-Za-z0-9_-' '_').log"
  set +e
  "$@" >"$log" 2>&1
  local got=$?
  set -e
  if [[ $got -eq $want ]]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    echo "FAIL: $desc (exit $got, wanted $want) -- see $log"
    tail -n 5 "$log" | sed 's/^/    /'
  fi
}
# expect_grep <pattern> <file> <description>
expect_grep() {
  if grep -q -- "$1" "$2"; then pass=$((pass + 1)); else
    fail=$((fail + 1))
    echo "FAIL: $3 (pattern '$1' not in $2)"
  fi
}

TOOLS=(sec-aim-stats sec-speed sec-save-sign sec-rate-limit sec-economy-audit
  sec-report-triage sec-config-harden sec-input-validate sec-collusion sec-integrity)
for t in "${TOOLS[@]}"; do
  expect 0 "$t --help" "$B/$t" --help
  expect 2 "$t bad flag" "$B/$t" --definitely-not-a-flag
done

# ---- sec-aim-stats
expect 0 "aim legit" "$B/sec-aim-stats" analyze $F/aim-legit.json
expect 1 "aim mixed" "$B/sec-aim-stats" analyze $F/aim-mixed.json
expect 1 "aim mixed json" "$B/sec-aim-stats" analyze $F/aim-mixed.json --json
expect_grep '"flagged": 2' "$O/aim_mixed_json.log" "aim json reports 2 flagged"
expect 0 "aim gen a" "$B/sec-aim-stats" gen --seed 99 --kinds human,snapbot --engagements 6 --out $O/aim-a.json
expect 0 "aim gen b" "$B/sec-aim-stats" gen --seed 99 --kinds human,snapbot --engagements 6 --out $O/aim-b.json
expect 0 "aim gen deterministic" cmp $O/aim-a.json $O/aim-b.json
expect 2 "aim bad kind" "$B/sec-aim-stats" gen --kinds wallhack --out $O/x.json
expect 2 "aim missing file" "$B/sec-aim-stats" analyze $O/nope.json

# ---- sec-speed
expect 0 "speed legit" "$B/sec-speed" check $F/moves-legit.json --rules $F/move-rules.toml
expect 1 "speed cheat" "$B/sec-speed" check $F/moves-cheat.json --rules $F/move-rules.toml
expect 1 "speed cheat json" "$B/sec-speed" check $F/moves-cheat.json --json
expect_grep '"flagged": 4' "$O/speed_cheat_json.log" "speed flags 4 cheaters"
expect 0 "speed gen" "$B/sec-speed" gen --seed 5 --kinds legit,fly --ticks 400 --out $O/moves.json
expect 1 "speed gen fly" "$B/sec-speed" check $O/moves.json

# ---- sec-save-sign
expect 0 "save keygen" "$B/sec-save-sign" keygen --seed 42 --out $O/test.key
expect 0 "save keygen deterministic" cmp $O/test.key $F/test.key
expect 0 "save sign" "$B/sec-save-sign" sign $F/save-payload.json --key $O/test.key --counter 7 --out $O/save7.json
expect 0 "save verify chain" "$B/sec-save-sign" verify $F/save-c3.json $F/save-c4.json --key $F/test.key --state $O/state.json --update-state --extract $O/payload.out
expect 0 "save payload extracted" cmp $O/payload.out $F/save-payload.json
expect 1 "save rollback" "$B/sec-save-sign" verify $F/save-c3.json --key $F/test.key --state $O/state.json
expect 1 "save tampered" "$B/sec-save-sign" verify $F/save-tampered.json --key $F/test.key
"$B/sec-save-sign" keygen --seed 43 --out $O/other.key >/dev/null
expect 1 "save other key" "$B/sec-save-sign" verify $F/save-c4.json --key $O/other.key
expect 2 "save missing key" "$B/sec-save-sign" verify $F/save-c4.json --key $O/missing.key

# ---- sec-rate-limit
expect 0 "rate legit" "$B/sec-rate-limit" simulate $F/requests-legit.json --policy $F/ratelimit-policy.toml
expect 1 "rate abuse" "$B/sec-rate-limit" simulate $F/requests-abuse.json --policy $F/ratelimit-policy.toml
expect_grep "missed abusers: 0" "$O/rate_abuse.log" "rate catches all abusers"
expect 0 "rate tune" "$B/sec-rate-limit" tune $F/requests-abuse.json --out $O/tuned.toml
expect 1 "rate tuned policy" "$B/sec-rate-limit" simulate $F/requests-abuse.json --policy $O/tuned.toml
expect 2 "rate bad fp" "$B/sec-rate-limit" tune $F/requests-abuse.json --max-fp 2

# ---- sec-economy-audit
expect 0 "economy clean" "$B/sec-economy-audit" audit $F/ledger-clean.json
expect 1 "economy exploits" "$B/sec-economy-audit" audit $F/ledger-exploits.json
for k in negative_balance phantom_item_transfer unsourced_mint trade_ring; do
  expect_grep "$k=1" "$O/economy_exploits.log" "economy finds $k"
done

# ---- sec-report-triage
expect 0 "triage normal" "$B/sec-report-triage" triage $F/reports-normal.json --queue-out $O/queue.json
expect 1 "triage brigade" "$B/sec-report-triage" triage $F/reports-brigade.json --json
expect_grep '"accused": "u0300"' "$O/triage_brigade.log" "triage names brigade victim"

# ---- sec-config-harden
expect 0 "harden good" "$B/sec-config-harden" $F/server-prod-good.toml --policy $F/hardening-policy.toml
expect 1 "harden bad" "$B/sec-config-harden" $F/server-prod-bad.toml --policy $F/hardening-policy.toml
expect 0 "harden good fail-on critical json" "$B/sec-config-harden" $F/server-prod-good.toml --policy $F/hardening-policy.toml --fail-on critical --json
expect 1 "harden builtin only" "$B/sec-config-harden" $F/server-prod-bad.toml
expect 2 "harden bad fail-on" "$B/sec-config-harden" $F/server-prod-good.toml --fail-on bogus

# ---- sec-input-validate
expect 0 "input complete" "$B/sec-input-validate" --schema $F/messages-schema.toml --validator $F/validator-complete.toml
expect 1 "input gaps" "$B/sec-input-validate" --schema $F/messages-schema.toml --validator $F/validator-gaps.toml --json
expect_grep '"failing": 6' "$O/input_gaps.log" "input finds 6 failing fields"

# ---- sec-collusion
expect 0 "collusion clean" "$B/sec-collusion" detect $F/matches-clean.json
expect 1 "collusion cheats" "$B/sec-collusion" detect $F/matches-collusion.json
expect_grep "WIN-TRADING p001 vs p002" "$O/collusion_cheats.log" "collusion win trading"
expect_grep "SOFT-TEAMING p003 + p004" "$O/collusion_cheats.log" "collusion soft teaming"

# ---- sec-integrity
cp -r $F/gamedata $O/gamedata
expect 0 "integrity fixture manifest" "$B/sec-integrity" verify $O/gamedata --manifest $F/gamedata.manifest.json --key $F/test.key
expect 0 "integrity build" "$B/sec-integrity" manifest $O/gamedata --key $F/test.key --out $O/manifest.json
expect 0 "integrity manifest reproducible" cmp $O/manifest.json $F/gamedata.manifest.json
printf 'weapon,damage\nrifle,300\npistol,15\n' >$O/gamedata/weapons.csv
rm $O/gamedata/levels/caves.cfg
printf 'injected' >$O/gamedata/scripts/aimbot.lua
expect 1 "integrity tampered dir" "$B/sec-integrity" verify $O/gamedata --manifest $F/gamedata.manifest.json --key $F/test.key
expect_grep "1 modified, 1 missing, 1 extra" "$O/integrity_tampered_dir.log" "integrity diff counts"
sed 's/"size": 4096/"size": 4097/' $F/gamedata.manifest.json >$O/forged-manifest.json
expect 1 "integrity forged manifest" "$B/sec-integrity" verify $F/gamedata --manifest $O/forged-manifest.json --key $F/test.key
expect 1 "integrity wrong key" "$B/sec-integrity" verify $F/gamedata --manifest $F/gamedata.manifest.json --key $O/other.key

echo "$pass checks passed, $fail failed"
[[ $fail -eq 0 ]]
