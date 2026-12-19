#!/usr/bin/env bash
# Smoke test: build every scr-* tool, run it on the fixtures, and assert the
# exit codes of passing (0) and failing (1) cases. Outputs go to out/.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$(pwd)
OUT="$ROOT/out"
mkdir -p "$OUT"

PROFILE=${PROFILE:-dev}
cargo build --profile "$PROFILE" --bins >/dev/null
TARGET_DIR=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
case "$PROFILE" in
  dev) BIN="$TARGET_DIR/debug" ;;
  *) BIN="$TARGET_DIR/$PROFILE" ;;
esac

PASS=0
FAIL=0

# expect <code> <description> <command...>
expect() {
  local want=$1 desc=$2
  shift 2
  local got=0
  "$@" >"$OUT/last.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    PASS=$((PASS + 1))
  else
    FAIL=$((FAIL + 1))
    echo "FAIL: $desc (expected exit $want, got $got): $*" >&2
    sed 's/^/    /' "$OUT/last.log" >&2
  fi
}

F=fixtures

# scr-lang
expect 0 "lang run wave_spawner" "$BIN/scr-lang" run $F/scripts/wave_spawner.scr
expect 0 "lang run loot_roll" "$BIN/scr-lang" run $F/scripts/loot_roll.scr --seed 7
expect 0 "lang run combat (json)" "$BIN/scr-lang" --json run $F/scripts/combat.scr
expect 0 "lang check good" "$BIN/scr-lang" check $F/scripts/wave_spawner.scr $F/scripts/combat.scr
expect 1 "lang check syntax error" "$BIN/scr-lang" check $F/scripts/bad_syntax.scr
expect 1 "lang check undefined names" "$BIN/scr-lang" check $F/scripts/bad_undefined.scr
expect 1 "lang budget stops runaway loop" "$BIN/scr-lang" run $F/scripts/runaway.scr --max-instructions 200000
expect 1 "lang memory budget" "$BIN/scr-lang" run $F/scripts/memory_hog.scr --max-memory 200000
expect 0 "lang disasm" "$BIN/scr-lang" disasm $F/scripts/combat.scr
"$BIN/scr-lang" disasm $F/scripts/combat.scr >"$OUT/combat.disasm"
expect 2 "lang missing file" "$BIN/scr-lang" run $F/scripts/does_not_exist.scr

# scr-bench
expect 0 "bench quick run" "$BIN/scr-bench" --scale 0.02 --runs 1 --json
"$BIN/scr-bench" --scale 0.02 --runs 1 --json >"$OUT/bench.json"
expect 1 "bench impossible gate" "$BIN/scr-bench" --scale 0.02 --runs 1 --filter fib --max-ns-per-op 0.0001

# scr-schema
expect 0 "schema good data" "$BIN/scr-schema" validate --schema $F/data/schema.toml --data $F/data/good --loc $F/data/strings.en.json
expect 1 "schema bad data" "$BIN/scr-schema" validate --schema $F/data/schema.toml --data $F/data/bad --loc $F/data/strings.en.json
expect 0 "schema describe" "$BIN/scr-schema" describe --schema $F/data/schema.toml
expect 2 "schema missing dir" "$BIN/scr-schema" validate --schema $F/data/schema.toml --data $F/data/nope

# scr-csv2data
expect 0 "csv2data good sheets" "$BIN/scr-csv2data" --schema $F/data/schema.toml $F/sheets/good/items.csv $F/sheets/good/abilities.csv \
  --out-dir "$OUT/csv" --binary "$OUT/csv/tables.gdtb" --loc-out "$OUT/csv/strings.json"
expect 1 "csv2data bad sheet" "$BIN/scr-csv2data" --schema $F/data/schema.toml $F/sheets/bad/items.csv

# scr-formula
expect 0 "formula check progression" "$BIN/scr-formula" check $F/formulas/progression.toml
expect 1 "formula check broken" "$BIN/scr-formula" check $F/formulas/broken.toml --max-abs 1e9
expect 1 "formula check syntax" "$BIN/scr-formula" check $F/formulas/bad_syntax.toml
expect 0 "formula eval" "$BIN/scr-formula" eval "base * (1 + level * 0.1)" --set base=10 --set level=5
expect 1 "formula eval div by zero" "$BIN/scr-formula" eval "10 / (x - 2)" --set x=2
expect 0 "formula sweep" "$BIN/scr-formula" sweep $F/formulas/progression.toml --formula damage --out "$OUT/damage.csv"

# scr-statemachine
expect 0 "fsm check sentry" "$BIN/scr-statemachine" check $F/machines/sentry.toml
expect 1 "fsm check broken door" "$BIN/scr-statemachine" check $F/machines/broken_door.toml
expect 0 "fsm compile" "$BIN/scr-statemachine" compile $F/machines/sentry.toml --out "$OUT/sentry.table.json"
expect 0 "fsm simulate" "$BIN/scr-statemachine" simulate $F/machines/sentry.toml spot "hit*5" repair --expect idle
expect 1 "fsm simulate wrong expectation" "$BIN/scr-statemachine" simulate $F/machines/sentry.toml spot "tick*10" --expect idle

# scr-mod-sandbox
expect 0 "sandbox friendly mod" "$BIN/scr-mod-sandbox" --policy $F/mods/policy.toml $F/mods/friendly_mod.scr --manifest "$OUT/manifest.json"
expect 1 "sandbox evil mod" "$BIN/scr-mod-sandbox" --policy $F/mods/policy.toml $F/mods/evil_mod.scr
expect 0 "friendly mod runs" "$BIN/scr-lang" run $F/mods/friendly_mod.scr

# scr-hotpatch
H=$F/hotpatch
expect 0 "hotpatch diff ours" "$BIN/scr-hotpatch" diff $H/v1 $H/ours --out "$OUT/ours.patch.json"
expect 0 "hotpatch diff theirs" "$BIN/scr-hotpatch" diff $H/v1 $H/theirs_ok --out "$OUT/theirs_ok.patch.json"
expect 0 "hotpatch diff conflicting" "$BIN/scr-hotpatch" diff $H/v1 $H/theirs_conflict --out "$OUT/theirs_conflict.patch.json"
expect 0 "hotpatch merge clean" "$BIN/scr-hotpatch" merge $H/v1 "$OUT/ours.patch.json" "$OUT/theirs_ok.patch.json" --out "$OUT/merged.patch.json"
expect 1 "hotpatch merge conflict" "$BIN/scr-hotpatch" merge $H/v1 "$OUT/ours.patch.json" "$OUT/theirs_conflict.patch.json"
expect 0 "hotpatch apply merged" "$BIN/scr-hotpatch" apply $H/v1 "$OUT/merged.patch.json" --out-dir "$OUT/patched"
expect 0 "hotpatch guarded diff" "$BIN/scr-hotpatch" diff $H/v1 $H/ours --tests --out "$OUT/ours.tested.json"
expect 1 "hotpatch stale apply" "$BIN/scr-hotpatch" apply $H/theirs_conflict "$OUT/ours.tested.json" --out-dir "$OUT/stale"
expect 1 "schema catches dangling ref introduced by merged patch" "$BIN/scr-schema" validate --schema $F/data/schema.toml --data "$OUT/patched"

# scr-tags
expect 0 "tags check registry+data" "$BIN/scr-tags" check --registry $F/tags/registry.tags --data $F/data/good
expect 1 "tags bad registry" "$BIN/scr-tags" check --registry $F/tags/bad_registry.tags
expect 1 "tags unknown tags in data" "$BIN/scr-tags" check --registry $F/tags/registry.tags --data $F/tags/baddata
expect 0 "tags query" "$BIN/scr-tags" query --registry $F/tags/registry.tags --data $F/data/good --any Element.Fire,Ability.Fire --none Item
expect 2 "tags query unknown tag" "$BIN/scr-tags" query --registry $F/tags/registry.tags --data $F/data/good --all Element.Fyre

# scr-lint
expect 0 "lint clean" "$BIN/scr-lint" $F/lint/clean.scr
expect 1 "lint messy" "$BIN/scr-lint" $F/lint/messy.scr
expect 1 "lint fix leaves unfixable findings" "$BIN/scr-lint" $F/lint/messy.scr --fix --out-dir "$OUT/lint"
expect 0 "lint-fixed output compiles" "$BIN/scr-lang" check "$OUT/lint/messy.scr"

# usage errors
expect 2 "usage error" "$BIN/scr-lang" frobnicate

rm -f "$OUT/last.log"
if [[ $FAIL -gt 0 ]]; then
  echo "$FAIL check(s) failed, $PASS passed" >&2
  exit 1
fi
echo "$PASS checks passed"
