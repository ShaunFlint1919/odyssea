# gdt-netcode: multiplayer netcode tools

Ten command-line tools for designing, measuring and verifying multiplayer netcode. They are
genre-agnostic. Every simulation is offline and deterministic: you pass an explicit `--seed`,
and a virtual clock replaces wall-clock sleeps. Only `net-fuzz-proto --send/--listen` opens real
sockets, and only on loopback.

These tools do not duplicate the existing UDP lag proxy, matchmaker or replay verifier.

Exit codes for every tool: **0** ok, **1** check failed, **2** usage, IO or parse error.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `net-rollback` | Runs a rollback-netcode harness. A deterministic integer fighting sim runs on two peers over a simulated link, with input delay, prediction, rollback/resimulate, a stall cap and redundant input packets carrying acks. Reports rollback rate and depth, mispredictions and stalls, and compares the per-frame checksums. | Any frame checksum diverges (it reports the first desync frame; `--inject-desync N` must be caught at N), peers cannot confirm all frames, or a rollback is deeper than `--max-depth` |
| `net-delta` | Benches snapshot delta compression. Reads an entity schema from TOML, quantizes it, encodes each snapshot against the last acked baseline (baselines follow simulated loss) with per-entity and per-field change bits and zig-zag delta size classes, bit-packs it, and runs a decode round-trip. | Wire kbps exceeds `budget_kbps`, a decode mismatches, or quantization error exceeds step/2 |
| `net-relevancy` | Simulates interest management. Compares grid, radius and priority-accumulator relevancy for N moving entities and C clients under a per-tick update budget: kbps per client, server egress, max starvation, p95 staleness, position error and wasted updates. | The checked strategy (`--check`, default `priority`) starves a relevant entity longer than `max_starvation_ticks` |
| `net-budget` | Calculates a bandwidth budget from tick and snapshot rate, players, visible entities, field bits × change rate, entity headers, UDP/IPv4 or IPv6 and protocol headers, and input redundancy. Gives kbps down and up per client, server egress and ingress, header overhead %, MTU fragments, and the max entities that fit the cap. | Down or up exceeds the platform cap (mobile 256/64, console 1024/256, pc 2048/512 kbps, or custom), a snapshot needs more than one fragment, or server egress exceeds `server_cap_mbps` |
| `net-clock` | Simulates clock sync and jitter buffers. NTP four-timestamp offset estimation uses a min-delay clock filter and EMA smoothing under drift. Fixed and adaptive (quantile-tracking) jitter buffers play out a snapshot stream. Reports offset error p50/p95, plus added latency against late-packet rate for each link profile. | The adaptive late rate exceeds `--max-late`, or p95 offset error exceeds `--max-offset-error-ms` |
| `net-lagcomp` | Tests lag-compensation hit validation. The server keeps a 60 Hz history. Clients see 20 Hz interpolated snapshots delayed by RTT/2 plus the interp delay, and fire seeded noisy shots. The server rewinds, capped by the rewind limit, interpolates and validates. It sweeps latency × rewind limit to give confirmed, false-miss and "shot behind cover" rates, the last using slab tests against wall boxes. | At the shipped `rewind_limit_ms`, the confirmed-hit rate is below `min_hit_rate` or the behind-cover rate is above `max_behind_cover_rate` |
| `net-lockstep-diff` | Diffs lockstep desync logs. Reads per-frame checksum logs from N peers (text `frame=N k=v ...`, a JSON array or JSON lines). Finds the first divergent frame, the divergent fields, the subsystems (the field prefix before `.`), the odd-one-out peer by majority vote, frame gaps, and a ±K context window. `--ignore` drops fields such as wall-clock timestamps. | Any divergence or missing frame |
| `net-reliable` | Runs a reliable-ordered channel over a lossy simulated link. It uses 16-bit seq/ack with a 32-bit ack bitfield, Jacobson/Karels RTO, per-message resend timers, RACK-style loss inference with fast retransmit, and AIMD with a random-loss tolerance. The receiver reconstructs wrapped ids, reorders, and verifies in-order, exactly-once delivery and payload integrity. Reports latency p50/p95/p99, retransmissions and wire overhead. | Not everything was delivered in time, a delivery is out of order or duplicated (`--break-dedup` must be caught), a header is corrupt, or p99 exceeds `--max-p99-ms` |
| `net-regions` | Plans server regions. Takes player populations (lat/lon + count) and candidate regions, and estimates RTTs as great-circle distance × route factor over fiber (200 km/ms) plus overhead. Computes coverage within the target RTT, picks the greedy best-k set, and runs an exact optimum check when there are no more than 50k subsets. Shows per-group assignments. | Coverage is below `min_coverage` |
| `net-fuzz-proto` | Fuzzes a packet protocol. A TOML packet format (u8/u16/u32, LEB128 varint, length-prefixed bytes, str, constants, max values) produces valid packets and 8 mutation kinds. They run through a bounds-checked reference parser inside `catch_unwind`. The tool checks round-trip, canonicality and worst-case size. `--parser naive` shows that panics are caught, and `--send` / `--listen` use real loopback UDP. | A panic, a valid packet is rejected, a round-trip fails, a non-canonical encoding is accepted, or the worst-case size is above `max_size` (exit 2 for an inconsistent schema) |

Link profiles, used wherever a tool takes `--link`, are `lan`, `good`, `wifi`, `mobile` and
`bad`, or a custom `latency_ms,jitter_ms,loss[,spike_prob]` (one-way).

## Examples

```bash
cd gamedev-tools/netcode
cargo build
B=../target/debug   # shared target dir, see ../.cargo/config.toml

$B/net-rollback --frames 1800 --link wifi --input-delay 2
$B/net-rollback --link wifi --inject-desync 400            # exit 1, reports frame 400
$B/net-delta fixtures/delta_ok.toml --link mobile --json
$B/net-relevancy fixtures/relevancy.toml --check priority
$B/net-budget fixtures/budget.toml
$B/net-budget fixtures/budget_mobile_over.toml              # exit 1
$B/net-clock --link wifi --link mobile --link 80,25,0.03 --fixed 0,1,2,4
$B/net-lagcomp fixtures/lagcomp.toml --rewind-limit-ms 200
$B/net-lockstep-diff fixtures/lockstep_a.log fixtures/lockstep_b.jsonl \
    fixtures/lockstep_c_desync.log --ignore wallclock_ms --context 3
$B/net-reliable --link bad --messages 5000 --max-p99-ms 2000
$B/net-regions fixtures/regions.json --k 3 --target-rtt-ms 60
$B/net-fuzz-proto fixtures/packet_move.toml --iterations 100000
$B/net-fuzz-proto fixtures/packet_move.toml --listen 127.0.0.1:47000 --duration 5 &
$B/net-fuzz-proto fixtures/packet_move.toml --send 127.0.0.1:47000 --duration 2 --rate 1000
```

## Layout

- `src/common.rs` holds the code the tools share: the SplitMix64 RNG, FNV-1a, a bounds-checked
  `BitWriter`/`BitReader`, `LinkProfile`/`SimLink` (latency, half-normal jitter, spikes, loss),
  the `InFlight` virtual-clock queue, percentiles, and the exit-code helper.
- `src/<tool>.rs` holds each tool's core algorithm and unit tests. The library uses `thiserror`.
- `src/bin/net-*.rs` are thin clap CLIs that use `anyhow`.
- `fixtures/` has a passing and a failing input for each checker.
- `scripts/smoke.sh` builds, runs every tool on pass and fail cases, asserts exit codes, writes
  outputs to `out/`, and prints `N checks passed`.

## Verify

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings \
  && cargo fmt --all --check && scripts/smoke.sh
```
