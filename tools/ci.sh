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
    # Hosted Windows runners can link the import stubs without the runtime DLLs.
    runtime=$(without vulkan vulkan-probe vector-font)
    "$cargo" test --locked --release --all-targets --no-default-features --features "$runtime"
    "$cargo" build --locked --release --all-targets --all-features
    exit
fi

"$cargo" fmt --check
./tools/shaders.sh --check
./tools/shaders-test.sh
cpu=$(without window vulkan-probe)
gl=$(without vulkan vulkan-probe)

check() {
    "$cargo" clippy --locked --all-targets "$@" -- -D warnings
    "$cargo" test --locked --release --all-targets "$@"
    "$cargo" test --locked --doc "$@"
}

check --no-default-features
check --no-default-features --features "$cpu"
check
check --no-default-features --features "$gl"
check --features vulkan
check --all-features
"$cargo" build --locked --release --no-default-features --features vulkan-probe --examples
for mode in --no-default-features --all-features; do
    "$cargo" rustdoc --locked --lib "$mode" -- -D warnings -D missing-docs
done
./tools/package-smoke.sh
