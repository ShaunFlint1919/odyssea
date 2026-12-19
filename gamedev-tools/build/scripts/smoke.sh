#!/usr/bin/env bash
# Smoke test: builds the workspace, runs every tool on pass and fail
# fixtures and asserts exit codes (0 ok, 1 check failure, 2 usage/IO error).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$HERE"

cargo build --quiet
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"
BIN="$TARGET_DIR/debug"
F=fixtures
OUT=out
rm -rf "$OUT"
mkdir -p "$OUT"

PASS=0
FAIL=0
LOG="$OUT/smoke.log"
: > "$LOG"

# check <description> <expected-exit> <command...>
check() {
  local desc="$1" want="$2"
  shift 2
  local got=0
  { echo "### $desc"; echo "\$ $*"; } >> "$LOG"
  "$@" >> "$LOG" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    PASS=$((PASS + 1))
    printf '  ok    %-58s (exit %s)\n' "$desc" "$got"
  else
    FAIL=$((FAIL + 1))
    printf '  FAIL  %-58s (exit %s, wanted %s)\n' "$desc" "$got" "$want"
  fi
}

# assert_file <description> <path> [grep-pattern]
assert_file() {
  local desc="$1" path="$2" pat="${3:-}"
  if [[ -s "$path" ]] && { [[ -z "$pat" ]] || grep -q -- "$pat" "$path"; }; then
    PASS=$((PASS + 1))
    printf '  ok    %-58s\n' "$desc"
  else
    FAIL=$((FAIL + 1))
    printf '  FAIL  %-58s (%s)\n' "$desc" "$path"
  fi
}

echo "== ship-deps"
check "deps: clean project passes" 0 "$BIN/ship-deps" $F/project -c $F/deps/deps.toml --dot $OUT/deps.dot
assert_file "deps: DOT graph written" $OUT/deps.dot "digraph assets"
check "deps: dead asset fails with --fail-on-dead" 1 "$BIN/ship-deps" $F/project -c $F/deps/deps.toml --fail-on-dead
check "deps: missing ref + cycle fails" 1 "$BIN/ship-deps" $F/project_broken -c $F/deps/deps.toml --json
check "deps: missing config is a usage error" 2 "$BIN/ship-deps" $F/project -c $F/deps/nope.toml

echo "== ship-cachekey"
check "cachekey: compute key A" 0 "$BIN/ship-cachekey" key $F/cache/textures.toml -o $OUT/key_a.json
check "cachekey: compute key B (quality override)" 0 "$BIN/ship-cachekey" key $F/cache/textures.toml --set quality=75 -o $OUT/key_b.json
KEY_A="$(grep -o '"key": "[0-9a-f]*"' $OUT/key_a.json | cut -d'"' -f4)"
check "cachekey: --expect matching key" 0 "$BIN/ship-cachekey" key $F/cache/textures.toml --expect "$KEY_A"
check "cachekey: --expect stale key fails" 1 "$BIN/ship-cachekey" key $F/cache/textures.toml --expect 0000000000000000
check "cachekey: explain identical records" 0 "$BIN/ship-cachekey" explain $OUT/key_a.json $OUT/key_a.json
check "cachekey: explain changed records" 1 "$BIN/ship-cachekey" explain $OUT/key_a.json $OUT/key_b.json

echo "== ship-cert"
check "cert: compliant config passes" 0 "$BIN/ship-cert" $F/cert/game_ok.json -r $F/cert/rules.toml -o $OUT/cert_ok.json
assert_file "cert: JSON report written" $OUT/cert_ok.json '"passed": true'
check "cert: non-compliant config fails" 1 "$BIN/ship-cert" $F/cert/game_bad.toml -r $F/cert/rules.toml

echo "== ship-save-migrate"
check "save-migrate: v1 -> v3" 0 "$BIN/ship-save-migrate" $F/saves/save_v1.json -r $F/saves/migrations.toml -o $OUT/save_v1_v3.json
assert_file "save-migrate: migrated save written" $OUT/save_v1_v3.json '"version": 3'
check "save-migrate: v2 -> v3 dry run" 0 "$BIN/ship-save-migrate" $F/saves/save_v2.json -r $F/saves/migrations.toml --dry-run
check "save-migrate: invalid save fails validation" 1 "$BIN/ship-save-migrate" $F/saves/save_bad.json -r $F/saves/migrations.toml -o $OUT/save_bad_out.json
if [[ -e $OUT/save_bad_out.json ]]; then FAIL=$((FAIL + 1)); echo "  FAIL  invalid save must not be written"; else PASS=$((PASS + 1)); echo "  ok    invalid save not written"; fi

echo "== ship-symbolize"
check "symbolize: crash log resolves" 0 "$BIN/ship-symbolize" $F/crash/crashes.log -m $F/crash/game.map -o $OUT/crashes.sym.txt
assert_file "symbolize: symbolized log written" $OUT/crashes.sym.txt "Physics::SolveContacts"
check "symbolize: stale map fails" 1 "$BIN/ship-symbolize" $F/crash/crashes_stale.log -m $F/crash/game.map
check "symbolize: overlapping map is an error" 2 "$BIN/ship-symbolize" $F/crash/crashes.log -m $F/crash/overlap.map

echo "== ship-patch"
check "patch: make" 0 "$BIN/ship-patch" make $F/patch/old.pak $F/patch/new.pak -o $OUT/update.gdtp
check "patch: apply" 0 "$BIN/ship-patch" apply $F/patch/old.pak $OUT/update.gdtp -o $OUT/new.pak
check "patch: output identical to target" 0 cmp $OUT/new.pak $F/patch/new.pak
check "patch: wrong source fails" 1 "$BIN/ship-patch" apply $F/patch/wrong_old.pak $OUT/update.gdtp -o $OUT/bad.pak
check "patch: info" 0 "$BIN/ship-patch" info $OUT/update.gdtp --json
check "patch: non-patch file is an error" 2 "$BIN/ship-patch" info $F/patch/old.pak

echo "== ship-size-trend"
cp $F/sizes/history_ok.jsonl $OUT/history.jsonl
check "size-trend: stable history passes" 0 "$BIN/ship-size-trend" --history $OUT/history.jsonl check --md $OUT/size.md
assert_file "size-trend: markdown report written" $OUT/size.md "Build size trend"
check "size-trend: add build" 0 "$BIN/ship-size-trend" --history $OUT/history.jsonl add --build b108 --total 105300000
check "size-trend: duplicate build rejected" 2 "$BIN/ship-size-trend" --history $OUT/history.jsonl add --build b108 --total 1
check "size-trend: still passes" 0 "$BIN/ship-size-trend" --history $OUT/history.jsonl check
check "size-trend: regression fails" 1 "$BIN/ship-size-trend" --history $F/sizes/history_regress.jsonl check
check "size-trend: budget exceeded fails" 1 "$BIN/ship-size-trend" --history $F/sizes/history_ok.jsonl check --budget 100000000

echo "== ship-changelog"
check "changelog: developer changelog" 0 "$BIN/ship-changelog" $F/changelog/commits.log --current 1.4.2 --all -o $OUT/CHANGELOG.md
assert_file "changelog: major bump detected" $OUT/CHANGELOG.md "## 2.0.0"
check "changelog: player notes" 0 "$BIN/ship-changelog" $F/changelog/commits.log --current 1.4.2 --player -o $OUT/PATCH_NOTES.md
assert_file "changelog: player note text used" $OUT/PATCH_NOTES.md "sortable grid"
check "changelog: strict passes on clean log" 0 "$BIN/ship-changelog" $F/changelog/commits.log --strict
check "changelog: strict fails on messy log" 1 "$BIN/ship-changelog" $F/changelog/commits_messy.log --strict

echo "== ship-mod-check"
check "mod-check: good mod set passes" 0 "$BIN/ship-mod-check" $F/mods/good --game-version 1.5.0
check "mod-check: bad mods fail" 1 "$BIN/ship-mod-check" $F/mods/good $F/mods/bad --game-version 1.5.0 --json
check "mod-check: game too new for range fails" 1 "$BIN/ship-mod-check" $F/mods/good --game-version 2.0.0
check "mod-check: bad game version is usage error" 2 "$BIN/ship-mod-check" $F/mods/good --game-version banana

echo "== ship-store-meta"
check "store-meta: valid metadata passes" 0 "$BIN/ship-store-meta" $F/store/meta_ok.json -r $F/store/rules.toml
check "store-meta: invalid metadata fails" 1 "$BIN/ship-store-meta" $F/store/meta_bad.json -r $F/store/rules.toml
check "store-meta: unknown store is usage error" 2 "$BIN/ship-store-meta" $F/store/meta_ok.json -r $F/store/rules.toml --store nope

echo "== --help"
for b in ship-deps ship-cachekey ship-cert ship-save-migrate ship-symbolize ship-patch ship-size-trend ship-changelog ship-mod-check ship-store-meta; do
  check "$b --help" 0 "$BIN/$b" --help
done

echo
if [[ "$FAIL" -ne 0 ]]; then
  echo "$FAIL check(s) FAILED, $PASS passed (details in $OUT/smoke.log)"
  exit 1
fi
echo "$PASS checks passed"
