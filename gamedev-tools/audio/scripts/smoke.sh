#!/usr/bin/env bash
# Smoke test: build the workspace, synthesize WAV fixtures into out/, run every tool
# on passing and failing inputs and assert the exit codes (0 ok, 1 check failed, 2 error).
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
OUT="$ROOT/out"
FIX="$ROOT/fixtures"

cargo build --quiet
BIN="${CARGO_TARGET_DIR:-$ROOT/../target}/debug"

rm -rf "$OUT"
mkdir -p "$OUT/logs"

passed=0
failed=0
n=0

# expect <exit-code> <description> <command...>
expect() {
    local want="$1" desc="$2"
    shift 2
    n=$((n + 1))
    local log="$OUT/logs/$(printf '%03d' "$n").log"
    local got=0
    "$@" >"$log" 2>&1 || got=$?
    if [[ "$got" == "$want" ]]; then
        passed=$((passed + 1))
        printf '  ok   [%s] %s\n' "$got" "$desc"
    else
        failed=$((failed + 1))
        printf '  FAIL [%s, wanted %s] %s\n' "$got" "$want" "$desc"
        sed 's/^/        | /' "$log" | head -20
    fi
}

echo "== aud-sfx-synth"
expect 0 "list presets" "$BIN/aud-sfx-synth" --list-presets
expect 0 "dump preset params" "$BIN/aud-sfx-synth" --preset laser --seed 4 --dump-params
expect 0 "drone from params" "$BIN/aud-sfx-synth" --params "$FIX/synth/drone.toml" -o "$OUT/drone.wav"
expect 0 "quiet tone" "$BIN/aud-sfx-synth" --params "$FIX/synth/quiet.toml" -o "$OUT/quiet.wav"
expect 0 "coin variations" "$BIN/aud-sfx-synth" --preset coin --seed 1 --variations 3 -o "$OUT/coin.wav" --json
expect 0 "explosion" "$BIN/aud-sfx-synth" --preset explosion --seed 3 -o "$OUT/explosion.wav"
expect 0 "jump (float32)" "$BIN/aud-sfx-synth" --preset jump --seed 2 --format float32 -o "$OUT/jump.wav"
expect 0 "click track 120 BPM" "$BIN/aud-sfx-synth" --preset hit --seed 5 --repeat 24 --bpm 120 -o "$OUT/click120.wav"
expect 0 "padded + DC offset" "$BIN/aud-sfx-synth" --preset jump --seed 2 --pad-start-ms 300 --pad-end-ms 600 --dc-offset 0.05 -o "$OUT/padded.wav"
expect 2 "invalid params rejected" "$BIN/aud-sfx-synth" --params "$FIX/synth/invalid.toml" -o "$OUT/invalid.wav"
expect 2 "unknown preset rejected" "$BIN/aud-sfx-synth" --preset kazoo -o "$OUT/kazoo.wav"

echo "== aud-loudness"
expect 0 "normalize coin to -16 LUFS" "$BIN/aud-loudness" normalize "$OUT/coin_000.wav" -o "$OUT/coin_norm.wav" --target -16
expect 0 "normalized file within target" "$BIN/aud-loudness" measure "$OUT/coin_norm.wav" "$OUT/drone.wav" --target -16 --tolerance 1 --max-true-peak -1 --json
expect 1 "quiet file fails target" "$BIN/aud-loudness" measure "$OUT/quiet.wav" --target -16 --tolerance 1
expect 2 "missing file is an IO error" "$BIN/aud-loudness" measure "$OUT/nope.wav"

echo "== aud-loop-finder"
expect 0 "drone loops seamlessly" "$BIN/aud-loop-finder" "$OUT/drone.wav" --min-len 1 --write "$OUT/drone_loop.wav" --crossfade-ms 5 --crop --meta "$OUT/drone_loop.json"
expect 1 "decaying explosion has no clean loop" "$BIN/aud-loop-finder" "$OUT/explosion.wav" --min-len 0.3
expect 2 "min length longer than file" "$BIN/aud-loop-finder" "$OUT/coin_000.wav" --min-len 5

echo "== aud-trim"
expect 1 "padded file fails check" "$BIN/aud-trim" --check "$OUT/padded.wav" --max-leading-ms 20 --max-trailing-ms 100
expect 0 "trim padded file" "$BIN/aud-trim" "$OUT/padded.wav" -o "$OUT/padded_trimmed.wav" --pad-end-ms 10 --json
expect 0 "trimmed file passes check" "$BIN/aud-trim" --check "$OUT/padded_trimmed.wav" --max-leading-ms 20 --max-trailing-ms 100
expect 2 "process mode needs --output" "$BIN/aud-trim" "$OUT/padded.wav"

echo "== aud-tempo"
expect 0 "click track is 120 BPM" "$BIN/aud-tempo" "$OUT/click120.wav" --expect-bpm 120 --grid "$OUT/click120_grid.json"
expect 1 "click track is not 100 BPM" "$BIN/aud-tempo" "$OUT/click120.wav" --expect-bpm 100
expect 2 "too short for analysis" "$BIN/aud-tempo" "$OUT/coin_000.wav"

echo "== aud-adpcm"
expect 0 "encode drone" "$BIN/aud-adpcm" encode "$OUT/drone.wav" -o "$OUT/drone_adpcm.wav"
expect 0 "decode drone" "$BIN/aud-adpcm" decode "$OUT/drone_adpcm.wav" -o "$OUT/drone_decoded.wav"
expect 0 "roundtrip tonal material" "$BIN/aud-adpcm" roundtrip "$OUT/drone.wav" "$OUT/drone_loop.wav" --min-snr 20 --json
expect 1 "noisy transients fail SNR" "$BIN/aud-adpcm" roundtrip "$OUT/click120.wav" --min-snr 20
expect 2 "decode rejects plain PCM" "$BIN/aud-adpcm" decode "$OUT/drone.wav" -o "$OUT/bad.wav"

echo "== aud-bank"
mkdir -p "$OUT/bank"
cp "$OUT/coin_000.wav" "$OUT/bank/coin.wav"
cp "$OUT/drone.wav" "$OUT/bank/drone.wav"
"$BIN/aud-sfx-synth" --preset jump --seed 9 -o "$OUT/bank/jump.wav" >/dev/null
cp "$FIX/bank/ui_bank.toml" "$FIX/bank/bad_bank.toml" "$OUT/bank/"
expect 0 "pack bank" "$BIN/aud-bank" pack "$OUT/bank/ui_bank.toml" -o "$OUT/ui.gdtbank"
expect 0 "inspect bank" "$BIN/aud-bank" inspect "$OUT/ui.gdtbank" --json
expect 0 "verify bank" "$BIN/aud-bank" verify "$OUT/ui.gdtbank"
expect 0 "extract bank" "$BIN/aud-bank" extract "$OUT/ui.gdtbank" -o "$OUT/bank_extracted"
expect 1 "bad manifest refused" "$BIN/aud-bank" pack "$OUT/bank/bad_bank.toml" -o "$OUT/bad.gdtbank"
cp "$OUT/ui.gdtbank" "$OUT/corrupt.gdtbank"
printf '\xff\xff\xff\xff' | dd of="$OUT/corrupt.gdtbank" bs=1 seek=40 conv=notrunc status=none
expect 1 "corrupted bank fails verify" "$BIN/aud-bank" verify "$OUT/corrupt.gdtbank"
expect 2 "not a bank" "$BIN/aud-bank" inspect "$OUT/drone.wav"

echo "== aud-vo-check"
for lang in en fr; do mkdir -p "$OUT/vo/$lang"; done
# Stand-in "recordings": blips padded to plausible line lengths.
"$BIN/aud-sfx-synth" --preset blip --seed 1 --pad-end-ms 700 -o "$OUT/vo/en/guard_halt.wav" >/dev/null
"$BIN/aud-sfx-synth" --preset blip --seed 2 --pad-end-ms 800 -o "$OUT/vo/fr/guard_halt.wav" >/dev/null
"$BIN/aud-sfx-synth" --preset coin --seed 3 --pad-end-ms 1100 -o "$OUT/vo/en/merchant_hello.wav" >/dev/null
"$BIN/aud-sfx-synth" --preset coin --seed 4 --pad-end-ms 1300 -o "$OUT/vo/fr/merchant_hello.wav" >/dev/null
expect 0 "complete VO set passes (strict)" "$BIN/aud-vo-check" "$FIX/vo/vo_good.toml" --root "$OUT/vo" --strict
expect 1 "broken VO manifest fails" "$BIN/aud-vo-check" "$FIX/vo/vo_bad.toml" --root "$OUT/vo" --json
"$BIN/aud-sfx-synth" --preset blip --seed 5 -o "$OUT/vo/en/orphan_line.wav" >/dev/null
expect 0 "extra file is only a warning" "$BIN/aud-vo-check" "$FIX/vo/vo_good.toml" --root "$OUT/vo"
expect 1 "extra file fails with --strict" "$BIN/aud-vo-check" "$FIX/vo/vo_good.toml" --root "$OUT/vo" --strict

echo "== aud-mix-graph"
expect 0 "good mixer graph" "$BIN/aud-mix-graph" "$FIX/mix/mix_good.toml" --dot "$OUT/mix_good.dot"
expect 1 "structurally broken graph" "$BIN/aud-mix-graph" "$FIX/mix/mix_bad.toml" --json
expect 1 "gain staging clips" "$BIN/aud-mix-graph" "$FIX/mix/mix_clip.toml"
expect 2 "graph file missing" "$BIN/aud-mix-graph" "$FIX/mix/nope.toml"

echo "== aud-attenuation"
expect 0 "curves within voice budget" "$BIN/aud-attenuation" "$FIX/attenuation/att_good.toml" --lut-dir "$OUT/lut" --plot
expect 0 "CSV LUT export" "$BIN/aud-attenuation" "$FIX/attenuation/att_good.toml" --lut-dir "$OUT/lut_csv" --lut-format csv --samples 32
expect 1 "voice budget exceeded" "$BIN/aud-attenuation" "$FIX/attenuation/att_over_budget.toml"
expect 1 "invalid curves" "$BIN/aud-attenuation" "$FIX/attenuation/att_bad_curve.toml" --json

echo
if [[ "$failed" -ne 0 ]]; then
    echo "$failed of $n checks FAILED ($passed passed)"
    exit 1
fi
echo "$passed checks passed"
