#!/usr/bin/env bash
# Enforces the repository's mandatory <= 500 lines-per-file hard limit on source files.
set -euo pipefail

readonly MAX_LINES=500

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

set --
for dir in crates plugins scripts; do
  if [ -d "$dir" ]; then
    set -- "$@" "$dir"
  fi
done

if [ "$#" -eq 0 ]; then
  echo "PASS: 0 source files checked (max ${MAX_LINES} lines per file)."
  exit 0
fi

tmp_files="$(mktemp)"
tmp_violations="$(mktemp)"
trap 'rm -f "$tmp_files" "$tmp_violations"' EXIT

find "$@" \
  -type d \( -name target -o -name .git -o -name node_modules \) -prune -o \
  -type f \( \
    -name '*.rs' -o \
    -name '*.html' -o \
    -name '*.css' -o \
    -name '*.js' -o \
    -name '*.sh' -o \
    -name '*.ps1' -o \
    -name '*.m' \
  \) -print0 > "$tmp_files"

checked=0
violations=0

while IFS= read -r -d '' file; do
  checked=$((checked + 1))
  lines="$(awk 'END { print NR }' < "$file")"
  if [ "$lines" -gt "$MAX_LINES" ]; then
    printf '%s %s\n' "$lines" "$file" >> "$tmp_violations"
    violations=$((violations + 1))
  fi
done < "$tmp_files"

if [ "$violations" -gt 0 ]; then
  LC_ALL=C sort -k1,1nr -k2,2 "$tmp_violations"
  echo "FAIL: ${violations} of ${checked} source file(s) exceed the ${MAX_LINES}-line hard limit."
  echo "Split oversized files into cohesive submodules (<= ${MAX_LINES} lines each) and re-run ./scripts/check-file-lines.sh."
  exit 1
fi

echo "PASS: all ${checked} source file(s) are within the ${MAX_LINES}-line limit."
