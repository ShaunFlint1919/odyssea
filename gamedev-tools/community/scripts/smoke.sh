#!/usr/bin/env bash
# Builds the workspace, runs every com-* tool on pass and fail inputs and
# asserts exit codes (0 pass, 1 check failure, 2 usage/IO error).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --quiet
BIN="${COM_BIN_DIR:-$(cd "$ROOT/.." && pwd)/target/debug}"
FX="$ROOT/fixtures"
OUT="$ROOT/out"
mkdir -p "$OUT"

passed=0
failed=0
# expect <code> <label> <cmd...>
expect() {
  local want="$1" label="$2"
  shift 2
  local got=0
  "$@" >"$OUT/smoke_${label}.log" 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    echo "FAIL [$label]: expected exit $want, got $got ($*)" >&2
    tail -n 5 "$OUT/smoke_${label}.log" >&2 || true
  fi
}

# --- generators (seeded) ---------------------------------------------------
expect 0 gen_chat "$BIN/com-chat-filter" gen --seed 7 --n 3000 --out "$OUT/chat.jsonl"
expect 0 gen_chat_bots "$BIN/com-chat-filter" gen --seed 7 --n 2000 --bots 3 --out "$OUT/chat_bots.jsonl"
expect 0 gen_chat_clean "$BIN/com-chat-filter" gen --seed 8 --n 1000 --toxic-rate 0 --out "$OUT/chat_clean.jsonl"
expect 0 gen_hist "$BIN/com-sanctions" gen --seed 3 --out "$OUT/sanction_history.jsonl"
expect 0 gen_appeals "$BIN/com-appeals" gen --seed 3 --out "$OUT/appeals.jsonl"
expect 0 gen_appeals_biased "$BIN/com-appeals" gen --seed 3 --bias 0.5 --out "$OUT/appeals_biased.jsonl"
expect 0 gen_tickets "$BIN/com-tickets" gen --seed 12 --n 150 --out "$OUT/tickets.jsonl"
expect 0 gen_tickets_tiny "$BIN/com-tickets" gen --seed 13 --n 6 --out "$OUT/tickets_tiny.jsonl"
expect 0 gen_fb_ok "$BIN/com-sentiment" gen --seed 2 --out "$OUT/feedback_ok.jsonl"
expect 0 gen_fb_bad "$BIN/com-sentiment" gen --seed 2 --bad-patch-day 25 --out "$OUT/feedback_bad.jsonl"
expect 0 gen_events_ok "$BIN/com-health" gen --seed 1 --out "$OUT/events_ok.jsonl"
expect 0 gen_events_bad "$BIN/com-health" gen --seed 1 --mod-delay-h 40 --overturn-rate 0.3 --deterrence 0 --out "$OUT/events_bad.jsonl"
expect 0 gen_reports_ok "$BIN/com-reports" gen --seed 4 --out "$OUT/reports_ok.jsonl"
expect 0 gen_reports_bad "$BIN/com-reports" gen --seed 4 --brigades 2 --out "$OUT/reports_bad.jsonl"

# --- com-chat-filter --------------------------------------------------------
expect 0 cf_lint_ok "$BIN/com-chat-filter" lint --config "$FX/filter.toml"
expect 1 cf_lint_bad "$BIN/com-chat-filter" lint --config "$FX/filter_bad.toml"
expect 0 cf_check_ok "$BIN/com-chat-filter" check --config "$FX/filter.toml" "I love scampi, gg wp"
expect 1 cf_check_block "$BIN/com-chat-filter" check --config "$FX/filter.toml" "visit sc4m-l1nk for fr33 g0ld"
expect 0 cf_scan_clean "$BIN/com-chat-filter" scan --config "$FX/filter.toml" --input "$OUT/chat_clean.jsonl" --json --out "$OUT/scan_clean.json"
expect 1 cf_scan_toxic "$BIN/com-chat-filter" scan --config "$FX/filter.toml" --input "$OUT/chat.jsonl" --verdicts "$OUT/verdicts_fast.jsonl"
expect 1 cf_scan_naive "$BIN/com-chat-filter" scan --config "$FX/filter.toml" --input "$OUT/chat.jsonl" --engine naive --verdicts "$OUT/verdicts_naive.jsonl"
expect 0 cf_engines_identical cmp "$OUT/verdicts_fast.jsonl" "$OUT/verdicts_naive.jsonl"
expect 1 cf_scan_txt "$BIN/com-chat-filter" scan --config "$FX/filter.toml" --input "$FX/messages.txt" --fail-on mask
expect 0 cf_bench "$BIN/com-chat-filter" bench --config "$FX/filter.toml" --n 20000 --iters 1 --json
expect 2 cf_missing "$BIN/com-chat-filter" scan --config "$FX/nope.toml" --input "$FX/messages.txt"
expect 2 cf_usage "$BIN/com-chat-filter" scan --bogus-flag

# --- com-filter-eval --------------------------------------------------------
expect 0 fe_ok "$BIN/com-filter-eval" --config "$FX/filter.toml" --corpus "$OUT/chat.jsonl" --baseline "$FX/filter_baseline.toml" --json --out "$OUT/filter_eval.json"
expect 1 fe_regression "$BIN/com-filter-eval" --config "$FX/filter_baseline.toml" --baseline "$FX/filter.toml" --seed 5
expect 1 fe_min_f1 "$BIN/com-filter-eval" --config "$FX/filter.toml" --seed 5 --min-f1 0.99

# --- com-names --------------------------------------------------------------
expect 0 names_ok "$BIN/com-names" --config "$FX/names.toml" --input "$FX/names_ok.txt"
expect 1 names_bad "$BIN/com-names" --config "$FX/names.toml" --input "$FX/names_bad.txt" --json --out "$OUT/names_bad.json"
expect 1 names_single "$BIN/com-names" --config "$FX/names.toml" --name "M0DERATOR"
expect 2 names_noinput "$BIN/com-names" --config "$FX/names.toml"

# --- com-spam ---------------------------------------------------------------
expect 0 spam_clean "$BIN/com-spam" --input "$OUT/chat.jsonl"
expect 1 spam_bots "$BIN/com-spam" --input "$OUT/chat_bots.jsonl" --json --out "$OUT/spam.json"

# --- com-sanctions ----------------------------------------------------------
expect 0 sanc_check_ok "$BIN/com-sanctions" check --policy "$FX/sanctions.toml"
expect 1 sanc_check_bad "$BIN/com-sanctions" check --policy "$FX/sanctions_bad.toml"
expect 0 sanc_replay "$BIN/com-sanctions" replay --policy "$FX/sanctions.toml" --history "$OUT/sanction_history.jsonl" --out "$OUT/sanctions.txt"
expect 1 sanc_replay_bans "$BIN/com-sanctions" replay --policy "$FX/sanctions.toml" --history "$OUT/sanction_history.jsonl" --max-ban-share 0
expect 1 sanc_replay_badpolicy "$BIN/com-sanctions" replay --policy "$FX/sanctions_bad.toml" --history "$OUT/sanction_history.jsonl"

# --- com-appeals ------------------------------------------------------------
expect 0 appeals_fair "$BIN/com-appeals" report --input "$OUT/appeals.jsonl" --max-overdue 5 --out "$OUT/appeals.txt"
expect 1 appeals_biased "$BIN/com-appeals" report --input "$OUT/appeals_biased.jsonl" --max-overdue 100
expect 1 appeals_overdue "$BIN/com-appeals" report --input "$OUT/appeals.jsonl" --now 900 --max-overdue 5

# --- com-tickets ------------------------------------------------------------
expect 0 tickets_eval "$BIN/com-tickets" eval --train "$FX/tickets_train.jsonl" --test "$OUT/tickets.jsonl"
expect 1 tickets_eval_tiny "$BIN/com-tickets" eval --train "$OUT/tickets_tiny.jsonl" --test "$OUT/tickets.jsonl"
expect 0 tickets_triage "$BIN/com-tickets" triage --train "$FX/tickets_train.jsonl" --input "$OUT/tickets.jsonl" --max-breaches 60 --json --out "$OUT/triage.json"
expect 1 tickets_breaches "$BIN/com-tickets" triage --train "$FX/tickets_train.jsonl" --input "$OUT/tickets.jsonl"

# --- com-ugc-check ----------------------------------------------------------
expect 0 ugc_ok "$BIN/com-ugc-check" --rules "$FX/ugc_rules.toml" --manifest "$FX/ugc_ok.json"
expect 1 ugc_bad "$BIN/com-ugc-check" --rules "$FX/ugc_rules.toml" --manifest "$FX/ugc_bad.json" --json --out "$OUT/ugc_bad.json"

# --- com-sentiment ----------------------------------------------------------
expect 0 sent_ok "$BIN/com-sentiment" trends --lexicon "$FX/lexicon.tsv" --topics "$FX/topics.toml" --feedback "$OUT/feedback_ok.jsonl" --patches "$FX/patches.json"
expect 1 sent_spike "$BIN/com-sentiment" trends --lexicon "$FX/lexicon.tsv" --topics "$FX/topics.toml" --feedback "$OUT/feedback_bad.jsonl" --patches "$FX/patches.json" --out "$OUT/sentiment_bad.txt"
expect 0 sent_score "$BIN/com-sentiment" score --lexicon "$FX/lexicon.tsv" "not bad at all, really fun"

# --- com-health -------------------------------------------------------------
expect 0 health_ok "$BIN/com-health" report --events "$OUT/events_ok.jsonl" --thresholds "$FX/health_thresholds.toml" --out "$OUT/health.md"
expect 1 health_bad "$BIN/com-health" report --events "$OUT/events_bad.jsonl" --thresholds "$FX/health_thresholds.toml" --out "$OUT/health_bad.md"

# --- com-reports ------------------------------------------------------------
expect 0 reports_ok "$BIN/com-reports" triage --input "$OUT/reports_ok.jsonl"
expect 1 reports_brigade "$BIN/com-reports" triage --input "$OUT/reports_bad.jsonl" --json --out "$OUT/reports_bad.json"

# --- --help for every tool ---------------------------------------------------
for t in chat-filter filter-eval names spam sanctions appeals tickets ugc-check sentiment health reports; do
  expect 0 "help_$t" "$BIN/com-$t" --help
done

if [[ "$failed" -ne 0 ]]; then
  echo "$failed check(s) failed, $passed passed" >&2
  exit 1
fi
echo "$passed checks passed"
