# gdt-ui: UI / UX / localization / accessibility tools

Ten genre-agnostic command-line tools for game UI pipelines. Each tool is a thin
clap front-end (`src/bin/ui-*.rs`) over a library module (`src/*.rs`). The only
dependencies are clap, serde, serde_json, toml, anyhow, thiserror and image
(PNG only). Fonts are parsed by hand in `src/font.rs`.

Exit codes are the same for every tool: **0** ok, **1** a check failed,
**2** usage, IO or parse error. Every validator accepts `--json`, and most
accept `--strict`, which makes warnings fail too.

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `ui-loc-check` | Validates translated string tables (nested/flat JSON, CSV) against the source language. Checks missing/extra keys, `{name}` / `%d` / `<b>` placeholder multisets, unbalanced markup, untranslated strings (prose only, ignoring placeholders), per-key max length in graphemes and expansion ratio. Prints coverage per language. | A key is missing, a translation is empty, placeholders or markup don't match, or a translation is over its length limit. With `--strict`, also fails on untranslated, extra or over-expanded strings. |
| `ui-pseudo-loc` | Pseudo-localizer. `table` and `text` add accents, length expansion (%), brackets and an optional RTL override (`--mode rtl`) while leaving placeholders, ICU bodies, tags, escapes and entities intact. `detect` scans captured UI text for strings that weren't pseudo-localized. | `detect` finds hard-coded lines, text concatenated outside the brackets, or a missing closing bracket (truncated text). |
| `ui-glyphs` | Font coverage checker. It parses the TTF/OTF table directory and the `cmap` subtables (formats 0/4/6/12) itself, takes a fallback chain of fonts, and reports which characters are missing, grouped by Unicode block, with the keys that use them. It also has `charset` (for subsetting), `info`, and `synth` (writes an outline-less test font). | A character used by a table (or listed in `--charset`) is in none of the fonts. |
| `ui-text-fit` | Wraps each localized string into its widget box using real advances, either from a font's `hmtx` (`--font`) or from a JSON metrics table. Breaks lines greedily at word boundaries, between CJK characters, and hard-breaks long words. Substitutes sample values for placeholders and auto-shrinks text down to `min_font_size`. | Text is wider than the box, has more than `max_lines` lines, or is taller than the box, even at the minimum size. |
| `ui-contrast` | WCAG 2.x contrast for theme pairs (AA/AAA, large text, 3:1 for UI components, alpha compositing). Simulates protanopia, deuteranopia, tritanopia and achromatopsia (Machado 2009) for palettes (`palette`) and PNG screenshots (`simulate`). | A pair is below the required ratio, or two colors in a `[[distinct]]` group fall below `min_delta_e` (CIE76) under any CVD simulation. |
| `ui-bindings` | Checks input bindings across contexts (with inheritance), keyboard and gamepad (button-name aliases: A = Cross, B = Circle, …), and platforms. | The same input is bound in overlapping contexts (unless `shares_with`), a required device has no binding, an action is unbound, a context is unknown, or an input is reserved by the system (Alt+F4, F12, Guide/Share…). Chord shadowing, chord-only and non-remappable actions are warnings. |
| `ui-subtitles` | SRT/WebVTT parser and validator. Checks overlaps, ordering, reading speed in chars/s (markup stripped), line count, line width in columns (CJK counts 2), min/max duration and gaps. `--fix` re-times cues: it extends them for reading speed and minimum duration, trims or delays neighbours (bounded by `--max-shift`), then writes SRT or VTT. | Any of the checks above fails. Gaps and over-long durations are warnings. |
| `ui-tokens` | Design-token compiler. Takes TOML tokens with `{group.name}` references, arithmetic with units (`{space.md} * 2`), string interpolation, and booleans/numbers. Outputs resolved `tokens.json`, `tokens.css`, `tokens.rs` and `Tokens.cs`. | There is a reference cycle, an unknown reference, a unit mismatch, or arithmetic on a non-number. Unused primitives, and semantic tokens missing from `--usage` files, are warnings. |
| `ui-flow` | Validates the screen-flow graph (JSON). Computes BFS depth to key screens, resolves `$prev` back-navigation, and can write a Graphviz DOT file with problem screens in red. | A screen can't be reached, is a dead end, or traps the player with no route back to the start; a transition target is unknown; a key screen is unreachable or deeper than `max_depth`; or a screen with focusable elements has no valid `focus_default` for controllers. |
| `ui-icu` | ICU MessageFormat parser and linter. Handles nested plural, select and selectordinal, `offset:`, `#`, apostrophe quoting, and number/date/time arguments. | A message has a syntax error, a plural/select lacks `other`, a plural is missing CLDR categories for its locale (one/few/many for ru/pl, six forms for ar…), or a translation's argument names or types differ from the source. Categories a locale never selects are warnings. |

## Examples

```bash
# from gamedev-tools/ui
B=../target/debug
cargo build

$B/ui-loc-check --source fixtures/loc/en.json --limits fixtures/loc/limits.json \
    fixtures/loc/fr.json fixtures/loc/de.json fixtures/loc/ja.json fixtures/loc/ar.json fixtures/loc/es.csv
$B/ui-loc-check --source fixtures/loc/en.json fr=fixtures/loc/bad/fr.json --json

$B/ui-pseudo-loc --mode rtl --expansion 40 table fixtures/loc/en.json --out out/en.pseudo.json
$B/ui-pseudo-loc detect fixtures/pseudo/capture_bad.txt

$B/ui-glyphs check --font fixtures/fonts/latin.ttf --font fixtures/fonts/cjk.ttf fixtures/loc/ja.json
$B/ui-glyphs charset fixtures/loc/*.json > out/charset.txt

$B/ui-text-fit --layout fixtures/fit/layout.json --metrics fixtures/fit/metrics.json fixtures/loc/*.json
$B/ui-text-fit --layout fixtures/fit/layout.json --font path/to/Game.ttf de=fixtures/loc/de.json

$B/ui-contrast check fixtures/contrast/theme_bad.toml --level AA
$B/ui-contrast simulate fixtures/contrast/hud.png --type deuteranopia --out out/cvd

$B/ui-bindings --platform pc,xbox,playstation fixtures/bindings/bad.toml

$B/ui-subtitles fixtures/subtitles/intro_ja.vtt --max-width 26 --max-cps 10
$B/ui-subtitles fixtures/subtitles/timing_de.srt --fix --max-shift 1500 --out out/fixed.vtt

$B/ui-tokens fixtures/tokens/theme.toml --out out/tokens --class ThemeTokens
$B/ui-flow fixtures/flow/menus.json --dot out/flow.dot && dot -Tsvg out/flow.dot > out/flow.svg
$B/ui-icu --source fixtures/icu/en.json fixtures/icu/ru.json fixtures/icu/ar.json fixtures/icu/ja.json
```

## Fixtures

`fixtures/` contains:

- string tables in en, fr, de, ja and ar (JSON) and es (CSV);
- synthetic fonts covering Latin, CJK and Arabic (made with `ui-glyphs synth`);
- widget layouts and advance metrics;
- passing and failing themes, plus a PNG screenshot;
- passing and failing bindings;
- SRT and VTT files (en, ja, fr, de, and one malformed file);
- token files;
- passing and failing screen flows;
- ICU messages in en, fr, ru, ar, ja and a bad pl file.

Every validator has at least one failing input.

## Tests

```bash
cargo test                                  # unit tests (2+ per tool)
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh                            # runs every tool, asserts exit codes, writes to out/
```

## Limits

- Grapheme counting is approximate: code points minus combining and zero-width marks. It isn't full UAX #29, so emoji ZWJ sequences count as several characters.
- `ui-text-fit` measures characters with no kerning and no Arabic contextual shaping, so its widths are an estimate for complex scripts.
- `ui-glyphs` reads only plain sfnt files; `.ttc` collections and WOFF are not supported.
- The plural category tables in `ui-icu` are a built-in CLDR subset, about 30 languages. Unlisted languages fall back to one/other.
