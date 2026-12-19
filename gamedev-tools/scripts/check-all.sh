#!/usr/bin/env bash
# Runs build, tests, clippy, fmt and the smoke script for every field workspace.
# Usage: scripts/check-all.sh [field ...]   (default: all fields)
set -uo pipefail
cd "$(dirname "$0")/.."
fields=("$@")
if [[ ${#fields[@]} -eq 0 ]]; then
  for d in */; do d=${d%/}; [[ -f $d/Cargo.toml ]] && fields+=("$d"); done
fi
failed=()
for f in "${fields[@]}"; do
  printf '\n\033[1;36m== %s\033[0m\n' "$f"
  if ( cd "$f" && cargo build -q && cargo test -q >/dev/null \
       && cargo clippy -q --all-targets -- -D warnings && cargo fmt --all --check \
       && scripts/smoke.sh | tail -1 ); then
    printf '\033[1;32mok\033[0m %s\n' "$f"
  else
    printf '\033[1;31mFAILED\033[0m %s\n' "$f"; failed+=("$f")
  fi
done
echo
if [[ ${#failed[@]} -eq 0 ]]; then echo "all ${#fields[@]} fields passed"; else echo "failed: ${failed[*]}"; exit 1; fi
