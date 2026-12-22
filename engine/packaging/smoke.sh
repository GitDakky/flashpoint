#!/bin/sh
# Run from an unpacked release. Never open a user's ledger or inherit runtime settings.
set -eu
umask 077
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
fp() { env -i PATH="$PATH" FP_WASM="$PWD/square.wat" ./flashpoint "$@"; }
test "$(fp --version)" = 'flashpoint 0.2.0'
fp --help | grep -q 'flashpoint run'
submit() { printf '%s' '[{"id":"probe","wasm":12}]' | fp run "$d/jobs.db"; }
submit > "$d/first"
grep -q '"output":144' "$d/first"
fp get "$d/jobs.db" probe > "$d/receipt"
grep -q '"output":144' "$d/receipt"
if submit > "$d/retry" 2>&1; then exit 1; fi
grep -q 'duplicate ID' "$d/retry"
fp get "$d/jobs.db" probe | cmp - "$d/receipt"
printf '%s\n' 'PASS: 12 squared = 144; receipt persisted; duplicate rejected.'
