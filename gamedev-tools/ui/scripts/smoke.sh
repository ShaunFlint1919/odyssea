#!/usr/bin/env bash
# Smoke test: build every ui-* tool, run each on passing and failing fixtures,
# and assert exit codes (0 = ok, 1 = check failed, 2 = usage/IO/parse error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
BIN="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/debug"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

PASSED=0
FAILED=0

# expect <code> <name> <cmd...>: run, log output to out/<name>.log, check exit code
expect() {
  local want="$1" name="$2"
  shift 2
  local got=0
  "$@" >"$OUT/$name.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    PASSED=$((PASSED + 1))
    printf '  ok   %-28s exit %s\n' "$name" "$got"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL %-28s exit %s (want %s), see out/%s.log\n' "$name" "$got" "$want" "$name"
  fi
}

# expect_file <name> <path>: assert a generated file exists and is non-empty
expect_file() {
  if [[ -s "$2" ]]; then
    PASSED=$((PASSED + 1))
    printf '  ok   %-28s %s\n' "$1" "${2#"$ROOT"/}"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL %-28s missing %s\n' "$1" "$2"
  fi
}

L="$FX/loc"
echo "ui-loc-check"
expect 0 loc-check-ok "$BIN/ui-loc-check" --source "$L/en.json" --limits "$L/limits.json" \
  --allow-identical menu.options --strict "$L/fr.json" "$L/de.json" "$L/ja.json" "$L/ar.json" "$L/es.csv"
expect 1 loc-check-bad "$BIN/ui-loc-check" --source "$L/en.json" --limits "$L/limits.json" "fr=$L/bad/fr.json"
expect 1 loc-check-bad-json "$BIN/ui-loc-check" --json --source "$L/en.json" "fr=$L/bad/fr.json"
expect 2 loc-check-missing-file "$BIN/ui-loc-check" --source "$L/nope.json" "$L/fr.json"
expect 2 loc-check-usage "$BIN/ui-loc-check" --source "$L/en.json"

echo "ui-pseudo-loc"
expect 0 pseudo-table "$BIN/ui-pseudo-loc" table "$L/en.json" --out "$OUT/pseudo/en.pseudo.json"
expect_file pseudo-table-file "$OUT/pseudo/en.pseudo.json"
expect 0 pseudo-rtl "$BIN/ui-pseudo-loc" --mode rtl --expansion 30 table "$L/de.json" --out "$OUT/pseudo/de.rtl.json"
expect 0 pseudo-text "$BIN/ui-pseudo-loc" text "Press {button} to <b>jump</b>"
expect 0 pseudo-detect-ok "$BIN/ui-pseudo-loc" detect "$FX/pseudo/capture_ok.txt"
expect 1 pseudo-detect-bad "$BIN/ui-pseudo-loc" detect "$FX/pseudo/capture_bad.txt"
# pseudo output must still pass the placeholder checks of ui-loc-check
expect 0 pseudo-roundtrip "$BIN/ui-loc-check" --source "$L/en.json" --max-expansion 3 "pseudo=$OUT/pseudo/en.pseudo.json"

F="$FX/fonts"
echo "ui-glyphs"
expect 0 glyphs-ok "$BIN/ui-glyphs" check --font "$F/latin.ttf" --font "$F/cjk.ttf" --font "$F/arabic.ttf" \
  "$L/en.json" "$L/fr.json" "$L/de.json" "$L/ja.json" "$L/ar.json" "$L/es.csv"
expect 1 glyphs-missing "$BIN/ui-glyphs" check --font "$F/latin.ttf" "$L/ja.json" "$L/ar.json"
expect 1 glyphs-missing-json "$BIN/ui-glyphs" check --json --font "$F/latin.ttf" --font "$F/cjk.ttf" "$L/ar.json"
expect 0 glyphs-info "$BIN/ui-glyphs" info "$F/cjk.ttf"
expect 2 glyphs-not-a-font "$BIN/ui-glyphs" check --font "$L/en.json" "$L/en.json"
expect 0 glyphs-synth "$BIN/ui-glyphs" synth --chars "ABC日本" --out "$OUT/synth.ttf"
expect 1 glyphs-synth-check "$BIN/ui-glyphs" check --font "$OUT/synth.ttf" "$L/en.json"

echo "ui-text-fit"
expect 0 text-fit-ok "$BIN/ui-text-fit" --layout "$FX/fit/layout.json" --metrics "$FX/fit/metrics.json" \
  "$L/en.json" "$L/fr.json" "$L/de.json" "$L/ja.json" "$L/ar.json" "$L/es.csv"
expect 1 text-fit-tight "$BIN/ui-text-fit" --layout "$FX/fit/layout_tight.json" --metrics "$FX/fit/metrics.json" \
  "$L/en.json" "$L/fr.json" "$L/de.json"
expect 0 text-fit-font "$BIN/ui-text-fit" --layout "$FX/fit/layout.json" --font "$F/latin.ttf" "$L/en.json"
expect 1 text-fit-pseudo "$BIN/ui-text-fit" --json --layout "$FX/fit/layout_tight.json" --metrics "$FX/fit/metrics.json" \
  "pseudo=$OUT/pseudo/en.pseudo.json"

C="$FX/contrast"
echo "ui-contrast"
expect 0 contrast-ok "$BIN/ui-contrast" check "$C/theme_ok.toml"
expect 1 contrast-bad "$BIN/ui-contrast" check "$C/theme_bad.toml"
expect 1 contrast-aaa "$BIN/ui-contrast" check --level AAA "$C/theme_ok.toml"
expect 0 contrast-ratio "$BIN/ui-contrast" ratio "#777777" "#FFFFFF"
expect 2 contrast-bad-color "$BIN/ui-contrast" ratio "#77" "#FFFFFF"
expect 0 contrast-palette "$BIN/ui-contrast" palette "$C/theme_bad.toml"
expect 0 contrast-simulate "$BIN/ui-contrast" simulate "$C/hud.png" --out "$OUT/cvd"
expect_file contrast-deutan-png "$OUT/cvd/hud.deuteranopia.png"

echo "ui-bindings"
expect 0 bindings-ok "$BIN/ui-bindings" --strict --platform pc,xbox,playstation,switch "$FX/bindings/ok.toml"
expect 1 bindings-bad "$BIN/ui-bindings" --platform pc,xbox "$FX/bindings/bad.toml"
expect 1 bindings-bad-json "$BIN/ui-bindings" --json "$FX/bindings/bad.toml"
expect 2 bindings-parse "$BIN/ui-bindings" "$C/theme_ok.toml"

S="$FX/subtitles"
echo "ui-subtitles"
expect 0 subtitles-srt-ok "$BIN/ui-subtitles" --strict "$S/intro_en.srt"
expect 0 subtitles-vtt-ja "$BIN/ui-subtitles" --max-width 26 --max-cps 10 "$S/intro_ja.vtt"
expect 1 subtitles-bad "$BIN/ui-subtitles" "$S/intro_fr_bad.srt"
expect 1 subtitles-timing "$BIN/ui-subtitles" "$S/timing_de.srt"
expect 0 subtitles-fix "$BIN/ui-subtitles" --fix --max-shift 1500 --out "$OUT/timing_de.fixed.vtt" "$S/timing_de.srt"
expect 0 subtitles-fixed-recheck "$BIN/ui-subtitles" --strict "$OUT/timing_de.fixed.vtt"
expect 2 subtitles-malformed "$BIN/ui-subtitles" "$S/malformed.srt"

T="$FX/tokens"
echo "ui-tokens"
expect 0 tokens-ok "$BIN/ui-tokens" --strict --out "$OUT/tokens" "$T/theme.toml"
expect_file tokens-css "$OUT/tokens/tokens.css"
expect_file tokens-cs "$OUT/tokens/Tokens.cs"
expect_file tokens-rs "$OUT/tokens/tokens.rs"
expect 1 tokens-broken "$BIN/ui-tokens" "$T/broken.toml"
expect 1 tokens-unused-strict "$BIN/ui-tokens" --strict --usage "$T/usage.cs" "$T/theme.toml"
expect 2 tokens-parse "$BIN/ui-tokens" "$L/en.json"

echo "ui-flow"
expect 0 flow-ok "$BIN/ui-flow" --strict --dot "$OUT/flow.dot" "$FX/flow/menus.json"
expect_file flow-dot "$OUT/flow.dot"
expect 1 flow-bad "$BIN/ui-flow" "$FX/flow/menus_bad.json"
expect 2 flow-parse "$BIN/ui-flow" "$L/en.json"

I="$FX/icu"
echo "ui-icu"
expect 0 icu-ok "$BIN/ui-icu" --strict --source "$I/en.json" "$I/fr.json" "$I/ru.json" "$I/ar.json" "$I/ja.json"
expect 1 icu-bad "$BIN/ui-icu" --source "$I/en.json" "$I/bad/pl.json"
expect 1 icu-bad-json "$BIN/ui-icu" --json --source "$I/en.json" "pl=$I/bad/pl.json"

TOTAL=$((PASSED + FAILED))
if [[ "$FAILED" -ne 0 ]]; then
  echo "$FAILED of $TOTAL checks FAILED"
  exit 1
fi
echo "$PASSED checks passed"
