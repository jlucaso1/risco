#!/usr/bin/env bash
# Unsafe-surface ratchet. Counts textual `unsafe {` blocks and
# `unsafe fn` / `unsafe impl` declarations per file under src/ and
# compares them with tools/unsafe-baseline.txt. The counts only go
# down. A change in either direction updates the baseline in the
# same PR, and any increase needs its justification in the PR
# description. New unsafe needs a Safety comment at the point or on
# the function. Extern declarations are not counted: the FFI
# signatures themselves are inherent, and their call sites are what
# this gate watches.
set -euo pipefail
cd "$(dirname "$0")/.."

baseline=tools/unsafe-baseline.txt

count_file() {
    local n
    n=$(grep -oE "$1" "$2" 2>/dev/null | wc -l | tr -d ' ' || true)
    printf '%s' "$n"
}

emit_table() {
    find src -name '*.rs' | sort | while IFS= read -r file; do
        blocks=$(count_file 'unsafe[[:space:]]*\{' "$file")
        decls=$(count_file 'unsafe (fn|impl)' "$file")
        if [ "$blocks" -gt 0 ] || [ "$decls" -gt 0 ]; then
            printf '%s %s %s\n' "$file" "$blocks" "$decls"
        fi
    done
}

if [[ ${1:-} == --update ]]; then
    {
        printf '# file blocks decls\n'
        emit_table
    } >"$baseline"
    echo "updated $baseline"
    exit 0
fi

actual=$(emit_table)
expected=$(grep -v '^#' "$baseline" | grep -v '^$' || true)
if [[ $actual != "$expected" ]]; then
    echo "unsafe counts differ from $baseline:" >&2
    diff <(printf '%s\n' "$expected") <(printf '%s\n' "$actual") >&2 || true
    echo "If this change is intentional, run ./tools/unsafe-count.sh --update in this PR and justify any increase in the PR description." >&2
    exit 1
fi
totals=$(printf '%s\n' "$actual" | awk '{b+=$2; d+=$3} END {printf "blocks=%d decls=%d", b, d}')
echo "unsafe counts match baseline ($totals)"
