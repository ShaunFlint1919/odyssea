#!/usr/bin/env bash
# A well-behaved sample loader: rejects anything unexpected with exit 1.
set -u
f="$1"
[ -s "$f" ] || exit 1
grep -q '"version"' "$f" || exit 1
exit 0
