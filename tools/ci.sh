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

# RISCO_FAST_TESTS=1 runs the test binaries through `forge test --fast`
# (one process per test, in parallel) instead of the libtest harness.
# --no-fail-fast keeps the whole selection running after a failure, as
# the harness does across binaries, and no retries are configured, so a
# flake still fails the job. Doc tests and --no-run compile passes stay
# on the plain command: --fast does not run doctests, and a compile-only
# pass has nothing to parallelize.
test() {
    if [[ ${RISCO_FAST_TESTS:-} == 1 ]]; then
        local arg
        for arg in "$@"; do
            if [[ $arg == --doc || $arg == --no-run ]]; then
                "$cargo" test "$@"
                return
            fi
        done
        "$cargo" test --fast --no-fail-fast --timeout 300 "$@"
    else
        "$cargo" test "$@"
    fi
}

if [[ ${RISCO_CI_MODE:-} == msrv ]]; then
    # The forge job runs the full gate set on Forge's pinned toolchain;
    # this mode only proves the crate still builds and its CPU-safe
    # tests pass on the MSRV from Cargo.toml, which Forge cannot serve
    # (its backend plugin links against one exact rustc). Clippy over
    # every target and feature catches MSRV-only lints and API use,
    # the --no-run pass links every target, and the CPU-safe selection
    # actually runs.
    runtime=$(without window vulkan-probe)
    "$cargo" clippy --locked --all-targets --all-features -- -D warnings
    test --locked --release --all-targets --no-default-features --features "$runtime"
    test --locked --release --all-targets --all-features --no-run
    exit
fi

if [[ ${RUNNER_OS:-$(uname -s)} == Windows* || ${OSTYPE:-} == msys* ]]; then
    # Hosted Windows runners may lack vulkan-1.dll and the FreeType DLL.
    # They link the import stubs, so build every target, but only run
    # the CPU-safe tests that need neither runtime. Windowed tests run
    # on Linux and on Windows machines with a Vulkan driver installed.
    runtime=$(without window vulkan-probe)
    "$cargo" clippy --locked --all-targets --no-default-features -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "$runtime" -- -D warnings
    "$cargo" clippy --locked --all-targets --all-features -- -D warnings
    test --locked --release --all-targets --no-default-features --features "$runtime"
    # --all-targets --no-run compiles every target, including the Win32
    # platform test binaries, linking the import stubs without running
    # them, so no separate build pass is needed.
    test --locked --release --all-targets --all-features --no-run
    exit
fi

"$cargo" fmt --check
./tools/shaders.sh --check
./tools/shaders-test.sh
cpu=$(without window vulkan-probe)

check() {
    "$cargo" clippy --locked --all-targets "$@" -- -D warnings
    test --locked --release --all-targets "$@"
    test --locked --doc "$@"
}

check --no-default-features
check --no-default-features --features "$cpu"
check
# The aliases only enable window. Small lib-only runs prove each one
# resolves, without repeating the whole default job for either.
for alias in vulkan wayland; do
    test --locked --release --lib --no-default-features --features "$alias"
done
check --all-features
# Fail-safe: window alone, with neither alias enabled, must really
# link the Vulkan loader and no GL library.
"$cargo" build --locked --release --no-default-features --features window --example panel
if command -v readelf >/dev/null 2>&1; then
    needed=$(readelf -d target/release/examples/panel)
    grep -q 'libvulkan\.so' <<<"$needed" || { echo "window-only panel does not link libvulkan" >&2; exit 1; }
    ! grep -Eq 'libEGL|libGL|libOpenGL|opengl' <<<"$needed" || { echo "window-only panel linked a GL library" >&2; exit 1; }
fi
"$cargo" build --locked --release --no-default-features --features vulkan-probe --examples
for mode in --no-default-features --all-features; do
    "$cargo" rustdoc --locked --lib "$mode" -- -D warnings -D missing-docs
done
./tools/package-smoke.sh
