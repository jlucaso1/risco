#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-forge}
metadata=$("$cargo" metadata --locked --no-deps --format-version 1)
./tools/features-test.sh

without() {
    jq -er -L tools 'include "features"; .packages[0] | without($ARGS.positional)' \
        --args "$@" <<<"$metadata" | tr -d '\r'
}

if [[ ${RUNNER_OS:-$(uname -s)} == Windows* || ${OSTYPE:-} == msys* ]]; then
    # Hosted Windows runners may lack vulkan-1.dll and the FreeType DLL.
    # They link the import stubs, so build every target, but only run
    # the CPU-safe tests that need neither runtime. Windowed tests run
    # on Linux and on Windows machines with a Vulkan driver installed.
    runtime=$(without window vulkan-probe)
    "$cargo" test --locked --release --all-targets --no-default-features --features "$runtime"
    "$cargo" build --locked --release --all-targets --all-features
    exit
fi

"$cargo" fmt --check
./tools/shaders.sh --check
./tools/shaders-test.sh
cpu=$(without window vulkan-probe)

check() {
    "$cargo" clippy --locked --all-targets "$@" -- -D warnings
    "$cargo" test --locked --release --all-targets "$@"
    "$cargo" test --locked --doc "$@"
}

check --no-default-features
check --no-default-features --features "$cpu"
check
check --features vulkan
check --all-features
"$cargo" build --locked --release --no-default-features --features vulkan-probe --examples
for mode in --no-default-features --all-features; do
    "$cargo" rustdoc --locked --lib "$mode" -- -D warnings -D missing-docs
done
./tools/package-smoke.sh
