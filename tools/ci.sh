#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-forge}
metadata=$("$cargo" metadata --locked --no-deps --format-version 1)
# cargo metadata resolves the real target directory, so a custom
# CARGO_TARGET_DIR moves every build output with the build. Both
# the Windows and the Linux branches below read binaries from it.
target_dir=$(jq -er '.target_directory' <<<"$metadata" | tr -d '\r')
./tools/features-test.sh
./tools/unsafe-count.sh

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

if [[ ${RUNNER_OS:-$(uname -s)} == Windows* || ${OSTYPE:-} == msys* ]]; then
    # Hosted Windows runners may lack vulkan-1.dll and the FreeType DLL.
    # They link the import stubs, so build every target, but only run
    # the tests that need neither runtime: the CPU-safe suite, plus the
    # ignored Win32 window tests, which drive a real window station and
    # never call Vulkan. That script supplies an aborting stub loader
    # so the test process can start without a driver; it proves the
    # Win32 window and event code, not Vulkan presentation, which no
    # Windows CI job exercises. The GPU readback suite runs on Linux
    # through tools/graphics.sh, outside CI.
    runtime=$(without window vulkan-probe)
    "$cargo" clippy --locked --all-targets --no-default-features -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "$runtime" -- -D warnings
    "$cargo" clippy --locked --all-targets --all-features -- -D warnings
    test --locked --release --all-targets --no-default-features --features "$runtime"
    CARGO="$cargo" ./tools/windows-window-tests.sh
    # --all-targets --no-run compiles every target, including the Win32
    # platform test binaries, linking the import stubs without running
    # them, so no separate build pass is needed.
    test --locked --release --all-targets --all-features --no-run
    # --no-run built the test harnesses, not the example binaries.
    # Build the four executables the subsystem check reads.
    "$cargo" build --locked --release --all-features --example panel --example vkcube --example sunward --example sunward-replay
    # The GUI examples must keep the Windows GUI subsystem (2) and
    # the stdout tools the console subsystem (3). Read the field
    # from the PE optional header of the binaries just built. It
    # sits 68 bytes into that header.
    pe_subsystem() {
        local a b c d e_lfanew lo hi
        read -r a b c d <<<"$(od -An -tu1 -j 60 -N 4 "$1")"
        e_lfanew=$((a + b * 256 + c * 65536 + d * 16777216))
        read -r lo hi <<<"$(od -An -tu1 -j $((e_lfanew + 24 + 68)) -N 2 "$1")"
        echo $((lo + hi * 256))
    }
    check_subsystem() {
        local got path="$target_dir/release/examples/$1.exe"
        [[ -f $path ]] || { echo "missing executable $path" >&2; exit 1; }
        got=$(pe_subsystem "$path")
        [[ $got == "$2" ]] || { echo "$1.exe subsystem $got, expected $2" >&2; exit 1; }
    }
    check_subsystem panel 2
    check_subsystem vkcube 2
    check_subsystem sunward 2
    check_subsystem sunward-replay 3
    exit
fi

"$cargo" fmt --check
./tools/shaders.sh --check
./tools/shaders-test.sh
./tools/budget-check-test.sh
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
    needed=$(readelf -d "$target_dir/release/examples/panel")
    grep -q 'libvulkan\.so' <<<"$needed" || { echo "window-only panel does not link libvulkan" >&2; exit 1; }
    ! grep -Eq 'libEGL|libGL|libOpenGL|opengl' <<<"$needed" || { echo "window-only panel linked a GL library" >&2; exit 1; }
fi
"$cargo" build --locked --release --no-default-features --features vulkan-probe --examples
for mode in --no-default-features --all-features; do
    "$cargo" rustdoc --locked --lib "$mode" -- -D warnings -D missing-docs
done
./tools/package-smoke.sh
CARGO="$cargo" ./tools/portable-check.sh
