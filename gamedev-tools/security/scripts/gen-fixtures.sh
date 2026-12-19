#!/usr/bin/env bash
# Regenerate the synthetic (seeded, deterministic) fixtures in fixtures/.
# Hand-written fixtures (configs, schemas, save payload, gamedata/) are not touched.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet
B="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/debug"
F=fixtures
"$B/sec-aim-stats" gen --seed 7 --kinds human,human,human,human,human,human --engagements 10 --out $F/aim-legit.json
"$B/sec-aim-stats" gen --seed 8 --kinds human,human,human,human,snapbot,smoothbot --engagements 10 --out $F/aim-mixed.json
"$B/sec-speed" gen --seed 3 --kinds legit,legit,legit,legit --ticks 600 --out $F/moves-legit.json
"$B/sec-speed" gen --seed 4 --kinds legit,legit,speedhack,teleport,noclip,fly --ticks 600 --out $F/moves-cheat.json
"$B/sec-speed" rules > $F/move-rules.toml
"$B/sec-rate-limit" gen --seed 5 --legit 12 --secs 60 --out $F/requests-legit.json
"$B/sec-rate-limit" gen --seed 6 --legit 12 --secs 60 --abusers stuffer,spammer,scraper,flooder --out $F/requests-abuse.json
"$B/sec-rate-limit" policy > $F/ratelimit-policy.toml
"$B/sec-economy-audit" gen --seed 9 --accounts 50 --txs 2000 --out $F/ledger-clean.json
"$B/sec-economy-audit" gen --seed 10 --accounts 50 --txs 2000 --exploits dupe,mint,ring,overdraft --out $F/ledger-exploits.json
"$B/sec-report-triage" gen --seed 11 --out $F/reports-normal.json
"$B/sec-report-triage" gen --seed 12 --brigade --out $F/reports-brigade.json
"$B/sec-collusion" gen --seed 13 --players 50 --duels 1200 --ffa 100 --out $F/matches-clean.json
"$B/sec-collusion" gen --seed 14 --players 50 --duels 1200 --ffa 100 --cheats --out $F/matches-collusion.json
"$B/sec-save-sign" keygen --seed 42 --out $F/test.key
echo "fixtures regenerated"
