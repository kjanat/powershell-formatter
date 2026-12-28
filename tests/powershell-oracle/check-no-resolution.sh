#!/usr/bin/env bash
# Optional Linux check. Trace just the compiled Rust test, outside Cargo and pwsh.
set -euo pipefail
cd "$(dirname "$0")/../.."
binary=$(cargo test --locked -p pwsh-ast --test directives --no-run --message-format=json |
    python3 -c 'import json,sys
for message in map(json.loads, sys.stdin):
    if message.get("executable") and message["target"]["name"] == "directives":
        print(message["executable"])')
trace=$(mktemp)
trap 'rm -f "$trace"' EXIT
strace -f -qq -s 4096 -e trace=%file,%network -o "$trace" \
    "$binary" --exact unresolved_imports_are_syntax_not_host_requests | grep '1 passed'
# Include failed lookups. The only executable should be the test binary itself.
if grep -Ei 'absent|Get-Example|connect\(' "$trace" ||
    [[ $(grep -cE 'execve(at)?\(' "$trace") != 1 ]]; then
    echo 'Unexpected lookup, network access or executable during parse' >&2
    exit 1
fi
