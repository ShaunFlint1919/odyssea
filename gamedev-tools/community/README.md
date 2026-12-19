# gdt-community — community, trust & safety, player support

Genre-agnostic command-line tools that protect players in online games:
chat filtering, name validation, spam and brigade detection, sanction
ladders, appeal fairness, ticket triage, UGC checks, sentiment trends and
community-health dashboards. Pure Rust (`unsafe_code = "forbid"`), no `rand`,
every generator takes an explicit `--seed`.

All blocklists use **mild placeholder terms** (`badword`, `meanie`, `noob`,
`scamlink`, `freegold`...). Swap in your own vocabulary in
`fixtures/filter.toml`.

## Tools

| Binary | What it does | Algorithm highlights |
|---|---|---|
| `com-chat-filter` | Chat filter engine: `scan`, `check`, `lint`, `gen`, `bench` | Normalization (case folding, leetspeak, Cyrillic/Greek/full-width homoglyphs, zero-width + separator stripping, spaced-letter merging, repeated-letter collapse) with an offset map; Aho–Corasick (dense DFA); allowlist against the Scunthorpe problem; whole-word terms; severity tiers → flag / mask / block |
| `com-filter-eval` | Scores a filter config on a labeled corpus | Precision / recall / F1 per category and per obfuscation style, FP/FN examples, per-category regression check against a baseline config |
| `com-names` | Username / clan-name validator | Length, per-script charset, TR39-style mixed-script restriction, confusable skeletons (`rn`→`m`, `0`→`o`, Cyrillic `а`→`a`...) vs reserved and staff names (substring + Levenshtein), blocklist via the chat filter, in-batch confusable collisions |
| `com-spam` | Spam / flood detector for chat streams | Sliding-window rate, near-duplicates via MinHash over char 4-grams, link and caps ratios, cross-player campaigns via LSH buckets in a time window, new-account weighting |
| `com-sanctions` | Sanction ladder engine | Points with exponential half-life decay, highest-step ladder (warning → mute → suspend → ban), policy consistency check, history replay with per-player state, overturned appeals ignored |
| `com-appeals` | Appeal queue + SLA + fairness audit | Priority from severity and SLA age only (spend never an input); SLA-normalized turnaround by spend tier with a seeded one-sided permutation test, so payers are not served faster |
| `com-tickets` | Support ticket triage | Multinomial naive Bayes (unigrams + bigrams, Laplace) trained on a labeled fixture, routing with urgent-keyword escalation, MinHash/LSH duplicate clustering + union-find, SLA breach report |
| `com-ugc-check` | UGC manifest validator (levels, mods, text) | Reuses the chat filter on names/descriptions; length limits, tag allow-list and required tags, tag → age-rating implications, extensions, per-file / total size, path traversal, duplicate ids |
| `com-sentiment` | Feedback / review sentiment trends | Original lexicon, 3-token negation window, intensifiers / diminishers, "but" clause weighting; per-topic daily series; EWMA baseline + pooled standard error for negative-spike detection, attributed to the latest patch |
| `com-health` | Community health dashboard (Markdown) | Reports per 1k matches, time-to-action (median / p90, look-back attribution), report action rate, 30-day re-offense rate, appeal and overturn rates vs TOML thresholds |
| `com-reports` | Player-report triage and brigading detection | Beta-posterior reporter credibility with new-account discount, collusion-resistant per-party `sqrt` aggregation, sliding-window bursts scored on party dominance, low credibility and new accounts |

Exit codes everywhere: **0** ok, **1** check failed (something flagged or a
threshold missed), **2** usage / IO / parse error. Every tool has `--help`,
and report commands have `--json` and `--out`.

## Examples

```bash
cargo build --release
B=../target/release            # shared target dir (see ../.cargo/config.toml)

# chat filter
$B/com-chat-filter gen --seed 7 --n 5000 --out out/chat.jsonl
$B/com-chat-filter scan --config fixtures/filter.toml --input out/chat.jsonl --verdicts out/verdicts.jsonl
$B/com-chat-filter check --config fixtures/filter.toml "visit sc4m-l1nk for fr33 g0ld"
$B/com-chat-filter lint --config fixtures/filter_bad.toml          # exit 1
$B/com-chat-filter bench --config fixtures/filter.toml --n 200000 --engine naive
$B/com-chat-filter bench --config fixtures/filter.toml --n 200000 --engine fast

# filter quality and regression gate
$B/com-filter-eval --config fixtures/filter.toml --corpus out/chat.jsonl --baseline fixtures/filter_baseline.toml

# names
$B/com-names --config fixtures/names.toml --input fixtures/names_bad.txt

# spam
$B/com-chat-filter gen --seed 7 --n 2000 --bots 3 --out out/chat_bots.jsonl
$B/com-spam --input out/chat_bots.jsonl

# sanctions
$B/com-sanctions check --policy fixtures/sanctions.toml
$B/com-sanctions gen --seed 3 --out out/history.jsonl
$B/com-sanctions replay --policy fixtures/sanctions.toml --history out/history.jsonl

# appeals (fair vs biased synthetic data)
$B/com-appeals gen --seed 3 --bias 0.5 --out out/appeals.jsonl
$B/com-appeals report --input out/appeals.jsonl --max-overdue 100

# tickets
$B/com-tickets gen --seed 12 --n 150 --out out/tickets.jsonl
$B/com-tickets eval --train fixtures/tickets_train.jsonl --test out/tickets.jsonl
$B/com-tickets triage --train fixtures/tickets_train.jsonl --input out/tickets.jsonl --max-breaches 60

# UGC
$B/com-ugc-check --rules fixtures/ugc_rules.toml --manifest fixtures/ugc_bad.json

# sentiment
$B/com-sentiment gen --seed 2 --bad-patch-day 25 --out out/feedback.jsonl
$B/com-sentiment trends --lexicon fixtures/lexicon.tsv --topics fixtures/topics.toml \
    --feedback out/feedback.jsonl --patches fixtures/patches.json

# health dashboard
$B/com-health gen --seed 1 --out out/events.jsonl
$B/com-health report --events out/events.jsonl --thresholds fixtures/health_thresholds.toml --out out/health.md

# report brigading
$B/com-reports gen --seed 4 --brigades 2 --out out/reports.jsonl
$B/com-reports triage --input out/reports.jsonl
```

## Layout

- `src/lib.rs`: shared library (`normalize`, `aho`, `filter`, `chatgen`,
  `text` (MinHash/LSH/union-find), `stats`, `rng`, `io`, `error`).
- `src/bin/com-*.rs`: the 11 tools.
- `fixtures/`: configs, policies, lexicon, passing and failing inputs.
- `scripts/smoke.sh`: builds, runs every tool on pass/fail inputs, asserts exit
  codes, prints `N checks passed`. Outputs go to `out/`.
- `BENCHMARKS.md`: chat-filter throughput before and after optimization.

## Checks

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings \
  && cargo fmt --all --check && scripts/smoke.sh
```
