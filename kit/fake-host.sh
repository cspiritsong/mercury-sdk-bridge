#!/bin/sh
# Test kit: a stand-in for mercury-python-host that records how sdk-bridge calls it, then fails.
# sdk-bridge clears the environment of the host, so the record goes beside this script:
# argv-<command>.txt, one argument for each line.
printf '%s\n' "$@" > "$(dirname "$0")/argv-$1.txt"
echo "fake host: refusing on purpose" >&2
exit 1
