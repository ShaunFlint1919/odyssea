# gdt-audio: game audio command-line tools

These are ten genre-agnostic audio pipeline tools written in Rust (`gdt-audio`, its own Cargo workspace).
The DSP is written from scratch: a 16/24/32-bit PCM and 32-bit float WAV reader/writer with `smpl` loop chunks, a radix-2 FFT, a SplitMix64 PRNG, BS.1770 filters and IMA-ADPCM. No audio crates are used.

Every tool uses the same exit codes: **0** = ok, **1** = a validation/check failed (the tool found problems), **2** = usage, IO or parse error.
Most tools accept `--json` for machine-readable output, and every tool documents its flags in `--help`.

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `aud-sfx-synth` | Parametric retro SFX synth (square/saw/sine/triangle/noise, pitch slide + acceleration, arpeggio, vibrato, duty sweep, punchy envelope, resonant low-pass, high-pass, bit-crush, retrigger). It has 8 seeded presets (jump, coin, explosion, laser, hit, powerup, blip, footstep) or reads TOML params, and can render variations, repeat on a BPM grid, add padding or DC. | Never (generator). Bad params exit 2. |
| `aud-loudness` | ITU-R BS.1770-4 integrated loudness (K-weighting, 400 ms blocks, -70 LUFS absolute and -10 LU relative gates), max momentary loudness, and a 4× oversampled true-peak estimate. `normalize` applies peak-safe gain to a target. | A file is outside `--target ± --tolerance` LUFS or above `--max-true-peak`. |
| `aud-loop-finder` | Searches rising zero-crossing pairs for seamless loops, scored by normalised cross-correlation around the seam × RMS match. It writes JSON metadata and/or a WAV with an `smpl` loop chunk (optional equal-power seam crossfade and crop). | The best loop scores below `--min-score`. |
| `aud-trim` | Trims leading/trailing silence (threshold measured against the per-channel median, so it is robust to DC). Adds padding and fades (linear/equal-power/S-curve) and removes DC (mean of the kept region or a 10 Hz DC blocker). | With `--check`: leading/trailing silence or DC offset above the limits, or the file is silent. |
| `aud-tempo` | Finds onsets by log-magnitude spectral flux with adaptive peak picking. Estimates BPM by prior-weighted autocorrelation with parabolic refinement, then fits a beat-grid phase. Writes a JSON grid. | `--expect-bpm` is not met (optionally half/double tempo is accepted) or confidence < `--min-confidence`. |
| `aud-adpcm` | IMA-ADPCM encoder/decoder (Microsoft WAV format 0x11, block headers, `fact` chunk). `roundtrip` reports SNR, max error and compression ratio. | Roundtrip SNR < `--min-snr`. |
| `aud-bank` | Packs WAVs from a TOML manifest into a sound bank: header, 16-byte-aligned blobs, a TOC sorted by FNV-1a id hash for binary search, a string table, per-sound CRC32, and deflate per sound when it saves at least 5 %. Also has `inspect`, `extract` and `verify`. | `pack`: duplicate ids or hash collisions, missing files, wrong sample rate, sounds that are too long. `verify`: CRC, size or TOC errors. |
| `aud-vo-check` | Validates voice-over manifests against `<root>/<lang>/<id>.wav`: missing/extra files, missing subtitles, unknown languages, duplicate ids, per-line duration limits, subtitle reading speed (chars/s), translation length ratio against the reference language, sample rate, silence and clipping. | Any error, or any warning with `--strict`. |
| `aud-mix-graph` | Validates mixer bus graphs: unknown references, routing cycles (topological sort), orphan/unreachable buses, and worst-case gain staging (sources × voices, coherent or power sum, through bus gains, pre/post-fader sends and limiters). Also checks ducking (self-duck, sidechain feeding its target, amount range, mutual ducks). Can export Graphviz DOT. | Any error finding (clipping, cycles, broken references, bad ducks), or any warning with `--strict`. |
| `aud-attenuation` | Designs 3D attenuation curves (inverse, inverse-square, linear, log, custom points), validates them, and computes each emitter's audible radius. Estimates concurrently audible voices from emitter density (planar or volume) and exports LUTs (JSON/CSV/f32 binary). Also prints an ASCII plot. | A curve is invalid (rising custom gains, inverted range, …), a curve reference is unknown, or the expected voices exceed `voice_budget`. Pop-at-max-distance is only a warning. |

## Build and test

```sh
cargo build
cargo test
scripts/smoke.sh      # builds, synthesizes fixtures into out/, runs every tool on pass + fail inputs
```

`out/` is git-ignored. WAV inputs are not committed. The smoke script generates them with `aud-sfx-synth`.

## Examples

```sh
# Synthesis
aud-sfx-synth --preset coin --seed 7 --variations 5 -o out/coin.wav
aud-sfx-synth --preset laser --seed 3 --dump-params > my_laser.toml   # tweak, then:
aud-sfx-synth --params my_laser.toml -o out/laser.wav
aud-sfx-synth --preset footstep --seed 2 --repeat 8 --bpm 110 -o out/steps.wav

# Loudness
aud-loudness measure out/*.wav --target -16 --tolerance 1 --max-true-peak -1
aud-loudness normalize in.wav -o out/norm.wav --target -18 --ceiling -1

# Loops, trimming, tempo
aud-loop-finder ambience.wav --min-len 2 --write out/ambience_loop.wav --crossfade-ms 10 --meta out/loop.json
aud-trim --check sfx/*.wav --max-leading-ms 10 --max-trailing-ms 200 --max-dc 0.005
aud-trim raw.wav -o out/clean.wav --threshold-db -55 --fade-out-ms 30 --dc highpass
aud-tempo music.wav --expect-bpm 128 --allow-octave --grid out/beats.json

# Codec and banks
aud-adpcm encode music.wav -o out/music_ima.wav
aud-adpcm roundtrip sfx/*.wav --min-snr 25
aud-bank pack fixtures/bank/ui_bank.toml -o out/ui.gdtbank
aud-bank inspect out/ui.gdtbank && aud-bank verify out/ui.gdtbank
aud-bank extract out/ui.gdtbank -o out/extracted --id ui/coin

# Data validation
aud-vo-check fixtures/vo/vo_good.toml --root vo/ --strict
aud-mix-graph fixtures/mix/mix_good.toml --dot out/mix.dot --sum coherent
aud-attenuation fixtures/attenuation/att_good.toml --plot --lut-dir out/lut --lut-format bin
```

## Fixtures

| File | Expected |
|---|---|
| `fixtures/synth/drone.toml`, `quiet.toml` | Render OK. The quiet tone fails a -16 LUFS target. |
| `fixtures/synth/invalid.toml` | Exit 2 (frequency out of range). |
| `fixtures/bank/ui_bank.toml` / `bad_bank.toml` | Packs / fails (duplicate id, missing file, too long). |
| `fixtures/vo/vo_good.toml` / `vo_bad.toml` | Passes / fails (missing text and files, too long, unknown language). |
| `fixtures/mix/mix_good.toml` / `mix_bad.toml` / `mix_clip.toml` | Passes / fails (cycle, unknown parent, self-duck, duck feedback) / fails (clipping). |
| `fixtures/attenuation/att_good.toml` / `att_over_budget.toml` / `att_bad_curve.toml` | Passes / fails (voice budget) / fails (invalid curves). |

## Known limitations

- IMA-ADPCM is weak on hard-edged square waves and broadband noise transients (the smoke test uses a noisy click track as its failing case). Tonal material easily exceeds 40 dB SNR.
- True peak uses a 48-tap 4× polyphase interpolator. It is a close estimate, not a certified meter.
- Tempo estimation assumes a roughly steady tempo. It does not track tempo changes.
