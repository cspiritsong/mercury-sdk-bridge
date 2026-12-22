#!/usr/bin/env bash
# Test that the kit never empties a folder that it did not make (the --work and --out folders).
# Usage: test-work-guard.sh <run-kit.py> [<stock_chat.py>]
# Runs no plugin, no sdk-bridge and no Mercury code: run-kit.py gets --only with a case name that
# does not exist, so it stops after it prepares the work folder.
# Checks:
#   1. A folder that is not empty and has no kit marker is refused and left as it is.
#   2. A folder that holds the kit marker is emptied and used.
#   3. A folder that does not exist is made, with the marker.
#   4. (with stock_chat.py) the chat proof's --out folder follows rule 1.
set -uo pipefail
runner=${1:?usage: test-work-guard.sh <run-kit.py> [<stock_chat.py>]}
chat=${2:-}
base=$(mktemp -d "${TMPDIR:-/tmp}/kit-work-guard-XXXXXX")
fail=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fail=1; fi; }
kit() {  # $1 = work folder
  python3 "$runner" --bridge x --host x --sdk x --wheels x --py x --pypath x --engine-test x \
    --gateway-test x --kit "$(dirname "$runner")" --work "$1" --label guard --only no-such-case \
    > "$base/out.txt" 2>&1
}
mkdir -p "$base/mine"
echo "keep me" > "$base/mine/keep.txt"
kit "$base/mine"; rc=$?
check "a non-empty folder without the kit marker is refused (exit not 0)" '[ "$rc" -ne 0 ]'
check "the refused folder is left as it was" '[ -f "$base/mine/keep.txt" ]'
check "the refusal says why" 'grep -q "not empty" "$base/out.txt"'

kit "$base/new"; rc=$?
check "a new folder is made and used (exit 0)" '[ "$rc" -eq 0 ]'
check "the new folder holds the kit marker" '[ -f "$base/new/.sdk-bridge-kit-work" ]'
echo "old result" > "$base/new/old.txt"
kit "$base/new"; rc=$?
check "a folder with the kit marker is emptied and used" '[ "$rc" -eq 0 ] && [ ! -e "$base/new/old.txt" ] && [ -f "$base/new/.sdk-bridge-kit-work" ]'

if [ -n "$chat" ]; then
  mkdir -p "$base/chat-out"
  echo "keep me" > "$base/chat-out/keep.txt"
  python3 "$chat" --python /bin/false --entry x --plugin "$base/none" --name x --script x --mock x \
    --out "$base/chat-out" > "$base/chat.txt" 2>&1
  check "stock_chat.py refuses a non-empty --out folder without the marker, and leaves it" '[ -f "$base/chat-out/keep.txt" ] && grep -q "not empty" "$base/chat.txt"'
fi
rm -rf "$base"
if [ "$fail" -eq 0 ]; then echo "WORK GUARD: PASS"; else echo "WORK GUARD: FAIL"; fi
exit "$fail"
