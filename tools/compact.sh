#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-gnu
out=target/compact
backend=${1:-opengl}
if [[ $# -gt 1 || ( $backend != opengl && $backend != vulkan ) ]]; then
    echo "Usage: $0 [opengl|vulkan]" >&2
    exit 2
fi
if [[ $backend == vulkan ]]; then out="$out/vulkan"; fi
mkdir -p "$out"
stage=$(mktemp -d "$out/.compact.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

# Sunward enables the window indirectly through input. Follow the feature graph
# so CPU examples and the standalone probe stay independent of the renderer.
forge metadata --locked --no-deps --format-version 1 |
    jq -er --arg backend "$backend" '
        .packages[] | .features as $graph | .targets[]
        | select(.kind == ["example"] and .crate_types == ["bin"])
        | (."required-features" // []) as $required
        | ([$required[] | recurse($graph[.][]?)] | index("window")) as $window
        | (if $backend == "vulkan" and $window then $required + ["vulkan"] else $required end) as $enabled
        | [.name, ($enabled | join(","))] | @tsv
    ' |
while IFS=$'\t' read -r example features; do
    forge +nightly-2026-11-13 rustc --locked --release --no-llvm-fallback \
        --target "$target" --no-default-features --features "$features" --example "$example" \
        -Zbuild-std=std,panic_unwind,panic_abort \
        -Zbuild-std-features=backtrace,panic-unwind,backtrace-trace-only \
        --config 'profile.release.package."*".opt-level="z"' \
        --config profile.release.strip=false --config profile.release.debug=1 \
        -- -C link-arg=-Wl,--exclude-libs,ALL

    elf="target/$target/release/examples/$example"
    # target/compact/vulkan is the directory for Vulkan builds.
    name=$example
    if [[ $example == vulkan ]]; then name=vulkan-probe; fi
    llvm-objcopy --only-keep-debug "$elf" "$stage/$name.debug"
    llvm-objcopy --strip-all --add-gnu-debuglink="$stage/$name.debug" "$elf" "$stage/$name"
    mv "$stage/$name.debug" "$stage/$name" "$out/"
    stat -c '%n %s bytes' "$out/$name"
done
