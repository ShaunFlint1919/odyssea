#!/usr/bin/env bash
# Smoke test: build, then run every ops-* tool on pass and fail fixtures and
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

TOOLS=(ops-events ops-funnel ops-retention ops-economy ops-loot ops-abtest ops-calendar ops-remote-config ops-leaderboard ops-pricing)
for t in "${TOOLS[@]}"; do
    check "help-$t" 0 "$t" --help
done

# ops-events
check events-gen        0 ops-events gen --users 120 --days 35 --install-days 5 --seed 42 --out "$OUT/events_gen.jsonl"
check events-gen-bad    0 ops-events gen --users 30 --days 5 --seed 43 --corrupt 10 --out "$OUT/events_gen_bad.jsonl"
check events-valid      0 ops-events validate --schema "$FX/events_schema.toml" "$FX/events_sample.jsonl"
check events-valid-gen  0 ops-events validate --schema "$FX/events_schema.toml" "$OUT/events_gen.jsonl" --json
check events-invalid    1 ops-events validate --schema "$FX/events_schema.toml" "$FX/events_bad.jsonl"
check events-invalid2   1 ops-events validate --schema "$FX/events_schema.toml" "$OUT/events_gen_bad.jsonl"
check events-noschema   2 ops-events validate --schema "$FX/missing.toml" "$FX/events_sample.jsonl"
check events-badargs    2 ops-events frobnicate

# ops-funnel
STEPS=install,tutorial_complete,store_open,purchase
check funnel-ok         0 ops-funnel "$FX/events_sample.jsonl" --steps "$STEPS" --window-hours 168 --min-overall 0.02
check funnel-json       0 ops-funnel "$OUT/events_gen.jsonl" --steps "$STEPS" --json
check funnel-fail       1 ops-funnel "$FX/events_sample.jsonl" --steps "$STEPS" --min-overall 0.25
check funnel-onestep    2 ops-funnel "$FX/events_sample.jsonl" --steps install

# ops-retention
check retention-ok      0 ops-retention "$OUT/events_gen.jsonl" --days 1,7,30 --activity-event session_start --min 1=0.3
check retention-fixture 0 ops-retention "$FX/events_sample.jsonl" --days 1,3,7 --json
check retention-fail    1 ops-retention "$FX/events_sample.jsonl" --days 1,7 --min 7=0.5
check retention-young   1 ops-retention "$FX/events_sample.jsonl" --days 1,30 --min 30=0.05
check retention-empty   2 ops-retention "$FX/missing.jsonl"

# ops-economy
check economy-ok        0 ops-economy "$FX/economy_ok.toml" --seed 3 --csv "$OUT/economy_ok.csv"
check economy-fail      1 ops-economy "$FX/economy_bad.toml" --json
check economy-badfile   2 ops-economy "$FX/pricing_ok.toml"

# ops-loot
check loot-ok           0 ops-loot "$FX/loot_ok.toml" --seed 5
check loot-item         0 ops-loot "$FX/loot_ok.toml" --item std_mage --json
check loot-fail         1 ops-loot "$FX/loot_bad.toml"
check loot-unknown      2 ops-loot "$FX/loot_ok.toml" --item no_such_item

# ops-abtest
check ab-prop-sig       0 ops-abtest prop --a-conv 200 --a-n 2000 --b-conv 260 --b-n 2000 --require-significant
check ab-prop-nsig      1 ops-abtest prop --a-conv 200 --a-n 2000 --b-conv 210 --b-n 2000 --require-significant
check ab-welch          0 ops-abtest welch "$FX/ab_revenue.csv" --require-significant
check ab-power-ok       0 ops-abtest power --baseline 0.10 --mde 0.02 --n 4000
check ab-power-under    1 ops-abtest power --baseline 0.10 --mde 0.02 --n 1000
check ab-srm-ok         0 ops-abtest srm --counts 10000,10080
check ab-srm-fail       1 ops-abtest srm --counts 10000,10600 --json
check ab-peek-ok        0 ops-abtest peek --looks 5 --p-values 0.4,0.2,0.05,0.01,0.004
check ab-peek-fail      1 ops-abtest peek --looks 5 --p-values 0.3,0.04,0.2,0.12,0.09
check ab-bad            2 ops-abtest prop --a-conv 10 --a-n 5 --b-conv 1 --b-n 5

# ops-calendar
check calendar-ok       0 ops-calendar "$FX/calendar_ok.toml" --rewards
check calendar-fail     1 ops-calendar "$FX/calendar_bad.toml" --json
check calendar-parse    2 ops-calendar "$FX/rc_prod_ok.json"

# ops-remote-config
check rc-ok             0 ops-remote-config --from "$FX/rc_staging.json" --to "$FX/rc_prod_ok.json" --rules "$FX/rc_rules.toml"
check rc-fail           1 ops-remote-config --from "$FX/rc_staging.json" --to "$FX/rc_prod_bad.json" --rules "$FX/rc_rules.toml" --json
check rc-noop           0 ops-remote-config --from "$FX/rc_staging.json" --to "$FX/rc_staging.json" --rules "$FX/rc_rules.toml"

# ops-leaderboard
check lb-gen            0 ops-leaderboard gen --players 600 --cheaters 9 --seed 77 --out "$OUT/leaderboard_gen.csv"
check lb-clean          0 ops-leaderboard scan "$FX/leaderboard_clean.csv"
check lb-cheaters       1 ops-leaderboard scan "$FX/leaderboard_cheaters.csv"
check lb-gen-scan       1 ops-leaderboard scan "$OUT/leaderboard_gen.csv" --json
check lb-strict         1 ops-leaderboard scan "$FX/leaderboard_clean.csv" --fail-on medium
check lb-bad            2 ops-leaderboard scan "$FX/rc_rules.toml"

# ops-pricing
check pricing-ok        0 ops-pricing "$FX/pricing_ok.toml"
check pricing-fail      1 ops-pricing "$FX/pricing_bad.toml" --json

# determinism: same seed -> byte-identical output
"$BIN/ops-events" gen --users 50 --days 10 --seed 9 --out "$OUT/det_a.jsonl" 2>/dev/null
"$BIN/ops-events" gen --users 50 --days 10 --seed 9 --out "$OUT/det_b.jsonl" 2>/dev/null
if cmp -s "$OUT/det_a.jsonl" "$OUT/det_b.jsonl"; then passed=$((passed + 1)); else failed=$((failed + 1)); echo "FAILED: determinism"; fi

if [[ "$failed" -ne 0 ]]; then
    echo "$failed checks failed, $passed passed"
    exit 1
fi
echo "$passed checks passed"
