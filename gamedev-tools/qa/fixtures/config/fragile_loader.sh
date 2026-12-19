#!/usr/bin/env bash
# A deliberately fragile sample loader: "crashes" (exit 134, like SIGABRT)
# on huge strings or a missing graphics section, mimicking an unchecked
# fixed-size buffer and a null dereference.
set -u
f="$1"
size=$(wc -c < "$f")
[ "$size" -gt 50000 ] && exit 134
grep -q '"graphics"' "$f" || exit 134
exit 0
