# gdt-retro — retro / homebrew / fantasy-console tools

Command-line tools for making **new** games under 8/16-bit-style hardware
constraints: tile budgets, few colours per tile, shared sub-palettes, sprites
per scanline, banked memory, chip-style audio, CPU cycle budgets and bitmap
fonts. Every constraint is described generically (for example "4 colours per
8×8 tile, 2 bpp planar"); no BIOS, ROM, logo or console-specific asset is
included. All fixture art, music and sound effects are original and are
generated deterministically by `retro-fixtures`.

Each tool has `--help` and `--json`. Exit codes: **0** ok, **1** check or
constraint failure, **2** usage / IO / parse error. Randomised steps take an
explicit `--seed`.

| Tool | What it does | Core algorithm |
|------|--------------|----------------|
| `retro-tiles` | PNG → tile set + tile map, 1–8 bpp, `planar-rows` / `planar-pairs` / `packed` encodings, unique-tile budget | flip-aware dedup (H, V, HV) with hashed tiles; decode + rebuild for a lossless round-trip proof |
| `retro-palette-fit` | Checks/fixes "C colours per tile from K shared sub-palettes" (+ shared backdrop), writes a corrected PNG | greedy set packing, then seeded local search (move/swap) on `1000·overflow + colours`; nearest-colour remap |
| `retro-sprites` | Sprite sheet → hardware sprites per frame; scene → per-scanline counts and a flicker plan | optimal per-band interval cover over every band offset; mirrored-piece dedup; scanline simulation searching cycle length × rotation step |
| `retro-compress` | RLE, small-window LZSS, canonical Huffman; ratio vs. decode-cycle estimates; byte budget | hash-chain LZ with lazy matching; length-limited (≤15 bit) canonical Huffman; every pack is verified |
| `retro-tracker` | Plain-text tracker module (`.rtm`) → validation with line numbers + WAV render | tick-based sequencer (arpeggio, slides, volume, duty, speed) over pulse / triangle / saw / LFSR noise voices |
| `retro-sfx-table` | Per-frame pitch/volume/duty SFX tables → validation, WAVs, packed `.bin` and `.byte` listing | hold-last envelopes, run-length frame packing behind an offset index, byte budget |
| `retro-bank-plan` | Assets with sizes, groups and deps → fixed + switchable bank assignment | union of must-be-together groups, first-fit-decreasing, seeded simulated annealing to cut switchable↔switchable references |
| `retro-cycles` | Per-frame cycle budget for a structured asm-like script with a TOML cost table | bottom-up best/avg/worst over loops, branches and calls; recursion detection; seeded Monte-Carlo p50/p95; hot lines |
| `retro-font` | PNG glyph grid → variable-width `RFNT` font; text-fits-box checker with preview | ink trimming, TOML kerning plus profile-based auto-kerning; greedy word wrap with real metrics |
| `retro-crt` | CRT preview of screenshots with integer upscale | linear-light beam scanlines, aperture/slot/shadow masks, bright-pass Gaussian bloom, barrel curvature, vignette, seeded grain |
| `retro-fixtures` | Regenerates `fixtures/png` and `fixtures/data` byte-for-byte | deterministic procedural pixel art |

## Examples

```bash
B=../target/debug   # the shared target dir lives in gamedev-tools/target

# Tiles: dedup + 2bpp planar, fail above 64 unique tiles
$B/retro-tiles fixtures/png/level.png --bpp 2 --encoding planar-rows --max-tiles 64 \
  --tiles-out out/level.chr --map-out out/level.map --sheet out/level_sheet.png

# Sub-palettes: 4 palettes x 4 colours (backdrop shared), write a fixed image
$B/retro-palette-fit fixtures/png/palette_bad.png --subpalettes 4 --colors 4 --seed 3 --fix out/fixed.png

# Sprites: metasprite tables, then a crowded scene with a flicker plan
$B/retro-sprites layout fixtures/png/sprite_sheet.png --frame-w 16 --frame-h 24 -o out/meta.json
$B/retro-sprites scene fixtures/sprites/scene_crowded.toml --allow-flicker --max-cycle 4

# Compression: compare codecs, then pack the smallest under a budget
$B/retro-compress bench fixtures/data/level.bin --frame-cycles 29780
$B/retro-compress pack fixtures/data/level.bin -o out/level.rz --codec best --budget 2048
$B/retro-compress unpack out/level.rz -o out/level.bin

# Audio
$B/retro-tracker fixtures/music/lantern_hill.rtm --wav out/lantern_hill.wav --seed 1
$B/retro-sfx-table fixtures/sfx/effects.toml --wav-dir out/sfx --bin out/sfx.bin --asm out/sfx.s

# Memory banks and CPU time
$B/retro-bank-plan fixtures/banks/game.toml --max-cross 1 --seed 1
$B/retro-cycles fixtures/cycles/game_loop.rcs --costs fixtures/cycles/costs.toml --samples 5000

# Fonts
$B/retro-font build fixtures/png/font.png --metrics fixtures/font/metrics.toml --auto-kern -o out/font.rfnt
$B/retro-font fit fixtures/png/font.png --metrics fixtures/font/metrics.toml \
  --text-file fixtures/font/dialogue.txt --box 120x40 --render out/dialogue.png

# CRT preview
$B/retro-crt fixtures/png/level.png -o out/level_crt.png --preset arcade
```

## Formats

* **Tile map** entries: u16 LE, bits 0–11 tile index, bit 14 H-flip, bit 15 V-flip.
* **RZ container** (`retro-compress`): `"RZ"`, codec id, window log2, original length (u32 LE), payload.
* **`.rtm` tracker module**: directives `title speed tickrate rows channels inst pattern … end order`;
  cells are `NOTE INST EFFECT` (`C-4 01 A37`, `--- .. ...`, `=== .. ...`), effects
  `A` arpeggio, `U`/`D` slide, `V` volume, `P` duty, `F` speed. `#` comments start a line or follow whitespace.
* **SFX table** (TOML): `[limits]` + `[[sfx]] name wave base_note priority pitch volume duty short_noise`.
* **Bank plan** (TOML): `[config] bank_size switchable_banks fixed_budget` + `[[asset]] name size fixed group deps`.
* **Cycle script**: `const`, `sub/endsub`, `frame/endframe`, `loop N/endloop`, `if PCT/else/endif`, `call`,
  and instructions priced by `[cost]` (operands with `[` pay `indirect`).
* **RFNT font**: header (magic, version, cell height, first code, count, spacing, line height,
  space width, kern count) + per-glyph width and 1bpp rows + kerning triples.

## Fixtures

`fixtures/png` and `fixtures/data` are produced by `retro-fixtures fixtures` (the smoke test
regenerates them and diffs). Text fixtures (`music/`, `sfx/`, `banks/`, `cycles/`, `sprites/`,
`font/`) are hand-written. Each checker has at least one failing input
(`palette_bad.png`, `scene_crowded.toml`, `noise.bin` with a budget, `broken.rtm`,
`sfx/broken.toml`, `banks/overflow.toml`, `cycles/heavy_frame.rcs`, missing glyphs / tight boxes).

## Development

```bash
cargo build && cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh        # prints "N checks passed"; outputs go to out/
```
