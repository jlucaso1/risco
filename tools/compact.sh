#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-gnu
out=target/compact
if [[ $# -gt 0 ]]; then
    echo "Usage: $0" >&2
    exit 2
fi
mkdir -p "$out"
stage=$(mktemp -d "$out/.compact.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

forge metadata --locked --no-deps --format-version 1 |
    jq -er -L tools 'include "features"; .packages[] | examples | @tsv' |
while IFS=$'\t' read -r example features; do
    forge +nightly-2026-11-13 rustc --locked --release --no-llvm-fallback \
        --target "$target" --no-default-features --features "$features" --example "$example" \
        -Zbuild-std=std,panic_unwind,panic_abort \
        -Zbuild-std-features=backtrace,panic-unwind,backtrace-trace-only \
        --config 'profile.release.package."*".opt-level="z"' \
        --config profile.release.strip=false --config profile.release.debug=1 \
        -- -C link-arg=-Wl,--exclude-libs,ALL

    elf="target/$target/release/examples/$example"
    name=$example
    if [[ $example == vulkan ]]; then name=vulkan-probe; fi
    llvm-objcopy --only-keep-debug "$elf" "$stage/$name.debug"
    llvm-objcopy --strip-all --add-gnu-debuglink="$stage/$name.debug" "$elf" "$stage/$name"
    mv "$stage/$name.debug" "$stage/$name" "$out/"
    stat -c '%n %s bytes' "$out/$name"
done
