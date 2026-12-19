#!/usr/bin/env bash
# Smoke test: build every tool, run it on passing and failing fixtures and
# assert exit codes (0 = ok, 1 = check failure, 2 = usage/IO error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
BIN="$TARGET/debug"
OUT="$ROOT/out"
FX="$ROOT/fixtures"
mkdir -p "$OUT"

passed=0
failed=0

# expect <exit code> <label> <command...>; stdout+stderr go to out/<label>.log
expect() {
  local want="$1" label="$2"
  shift 2
  local got=0
  "$@" >"$OUT/$label.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL: $label (expected exit $want, got $got): $*" >&2
    sed 's/^/    /' "$OUT/$label.log" | head -20 >&2
  fi
}

# expect_grep <label> <pattern>: the log of <label> must contain <pattern>.
expect_grep() {
  if grep -q -- "$2" "$OUT/$1.log"; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL: $1.log does not contain '$2'" >&2
  fi
}

# story-script
expect 0 script_ok        "$BIN/story-script" "$FX/script/lighthouse.tide" -o "$OUT/lighthouse.json"
expect 0 script_softlock  "$BIN/story-script" "$FX/script/softlock.tide" -o "$OUT/softlock.json"
expect 1 script_broken    "$BIN/story-script" --check "$FX/script/broken.tide"
expect_grep script_broken "broken.tide:7: error\[S012\]"
expect_grep script_broken "error\[S016\]: unreachable knot 'cellar'"
expect 0 script_json      "$BIN/story-script" --json --check "$FX/script/lighthouse.tide"
expect 2 script_missing   "$BIN/story-script" "$FX/script/nope.tide"

# story-play
expect 0 play_explore     "$BIN/story-play" "$OUT/lighthouse.json" --explore --min-endings 3
expect_grep play_explore  "distinct endings: 3"
expect 1 play_softlock    "$BIN/story-play" "$FX/script/softlock.tide" --explore
expect_grep play_softlock "reproduce with --choices 1,1,1,2"
expect 1 play_softlock_replay "$BIN/story-play" "$FX/script/softlock.tide" --choices 1,1,1,2
expect 0 play_scripted    "$BIN/story-play" "$FX/script/lighthouse.tide" --choices 1,1,2,1
expect_grep play_scripted "THE END (ending_light)"
expect 1 play_min_endings "$BIN/story-play" "$OUT/lighthouse.json" --explore --min-endings 5
expect 2 play_bad_choice  "$BIN/story-play" "$FX/script/lighthouse.tide" --choices 9
expect 2 play_broken      "$BIN/story-play" "$FX/script/broken.tide" --explore
expect 0 play_interactive bash -c "printf '3\n4\n' | '$BIN/story-play' '$FX/script/lighthouse.tide'"

# story-quests
expect 0 quests_ok        "$BIN/story-quests" "$FX/quests/quests.toml" --items "$FX/items/items.toml"
expect_grep quests_ok     "critical path (5 quests"
expect 1 quests_bad       "$BIN/story-quests" "$FX/quests/quests_bad.toml" --items "$FX/items/items.toml"
expect_grep quests_bad    "Q005"
expect 0 quests_json      "$BIN/story-quests" --json "$FX/quests/quests.toml"

# story-items
expect 0 items_ok         "$BIN/story-items" "$FX/items/items.toml" --loc "$FX/items/loc.toml"
expect 1 items_bad        "$BIN/story-items" "$FX/items/items_bad.toml" --loc "$FX/items/loc.toml"
expect_grep items_bad     "items_bad.toml:9: error\[I004\]"

# story-curves
expect 0 curves_ok        "$BIN/story-curves" "$FX/curves/curves.toml" --format csv -o "$OUT/curves.csv"
expect 0 curves_json      "$BIN/story-curves" "$FX/curves/curves.toml" --json
expect 1 curves_bad       "$BIN/story-curves" "$FX/curves/curves_bad.toml"
expect_grep curves_bad    "C002"

# story-combat
expect 0 combat_ok        "$BIN/story-combat" "$FX/combat/combat.toml"
expect 1 combat_bad       "$BIN/story-combat" "$FX/combat/combat_bad.toml"
expect_grep combat_bad    "B005"
expect 0 combat_json      "$BIN/story-combat" "$FX/combat/combat.toml" --json --trials 200

# story-crafting
expect 0 craft_ok         "$BIN/story-crafting" "$FX/crafting/recipes.toml"
expect 0 craft_tree       "$BIN/story-crafting" "$FX/crafting/recipes.toml" --item keeper_lantern --qty 3
expect_grep craft_tree    "saltglass_sand x36"
expect 1 craft_bad        "$BIN/story-crafting" "$FX/crafting/recipes_bad.toml"
expect_grep craft_bad     "R009"

# story-save
expect 0 save_ok          "$BIN/story-save" inspect "$FX/save/slot1_day3.json" --quests "$FX/quests/quests.toml" --items "$FX/items/items.toml"
expect 1 save_stale       "$BIN/story-save" inspect "$FX/save/slot2_stale.json" --quests "$FX/quests/quests.toml" --items "$FX/items/items.toml"
expect_grep save_stale    "lantern_oil_v1"
expect 0 save_diff        "$BIN/story-save" diff "$FX/save/slot1_day3.json" "$FX/save/slot1_day5.json" --fail-on-regression
expect 1 save_diff_regr   "$BIN/story-save" diff "$FX/save/slot1_day5.json" "$FX/save/slot2_stale.json" --fail-on-regression

# story-vo-coverage
expect 0 vo_ok            "$BIN/story-vo-coverage" "$FX/vo/vo.toml" --script "$FX/script/lighthouse.tide" --script "$OUT/softlock.json" --missing-csv "$OUT/vo_missing.csv"
expect 1 vo_bad           "$BIN/story-vo-coverage" "$FX/vo/vo_bad.toml" --script "$FX/script/lighthouse.tide"
expect_grep vo_bad        "V107"

# story-lore
expect 0 lore_ok          "$BIN/story-lore" "$FX/lore/glossary.toml" "$FX/lore/docs"
expect 1 lore_bad         "$BIN/story-lore" "$FX/lore/glossary.toml" "$FX/lore/docs" "$FX/lore/docs_bad"
expect_grep lore_bad      "chapter2.md:4: error\[L005\]"
expect 2 lore_usage       "$BIN/story-lore" "$FX/lore/glossary.toml"

# --help works everywhere
for b in story-script story-play story-quests story-items story-curves story-combat story-crafting story-save story-vo-coverage story-lore; do
  expect 0 "help_$b" "$BIN/$b" --help
done

if (( failed > 0 )); then
  echo "$failed checks FAILED, $passed passed" >&2
  exit 1
fi
echo "$passed checks passed"
