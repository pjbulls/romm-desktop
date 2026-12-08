#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
out=$(mktemp)
${CC:-cc} -std=c99 -I"$here/vendor/argosy-sigil/include" "$here/tests/layout_probe.c" -o "$out"
"$out"
rm -f "$out"
