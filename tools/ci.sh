#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-cargo}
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

# Tests run on plain cargo. The forge --fast runner left with the
# Forge backend on 2026-12-20 (see the dated note in the README Test
# section). Keeping an env-gated forge path after the switch would
# be dead weight in CI, which no longer installs forge.
test() {
    "$cargo" test "$@"
}

# Lint each distinct example feature set on its own. An example set
# is the smallest feature list that example is built with, so a
# field read only under another feature stays unread in its own
# set and -D warnings fails the run. The feature graph has 25
# names, so the full power set would be 33554432 runs. The 15
# metadata sets derived below plus the no-default, default, cpu and
# all-features runs in each branch cover every feature in at least
# one run where its code compiles. These runs lint only. The
# extreme sets also run the test suites, and Windows runners have
# no Vulkan loader or FreeType DLL to run the windowed suites.
lint_example_sets() {
    local sets set
    sets=$(jq -er -L tools 'include "features"; [.packages[0]|examples] | map(.[1]|select(length>0)|split(",")|sort|join(",")) | unique | .[]' <<<"$metadata")
    while IFS= read -r set; do
        "$cargo" clippy --locked --all-targets --no-default-features --features "$set" -- -D warnings
    done <<<"$sets"
}

# Documented combos no example required-features list states. The
# first is the README sunward soft route. The second is the scalar
# CPU-presented window the README describes, where soft-present
# platform code compiles without the soft SIMD kernels. A
# soft-present singleton would compile none of it, because the
# platform module needs window. The third is the executor-only
# embedder route: soft-executor without std, where the strip
# dispatch compiles with no std worker pool behind it. The cpu
# and all-features sets always pair it with std, so no other run
# covers that split. The fourth is the Vulkan damage present
# without the CPU present, where the damage types compile with
# no soft-present code behind them; all-features always pairs
# the two.
lint_documented() {
    "$cargo" clippy --locked --all-targets --features "soft,soft-present,input,mesh3d,text,vector" -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "soft-present" -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "soft-executor" -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "window,vulkan-damage" -- -D warnings
    for preset in app cpu drawing; do
        "$cargo" clippy --locked --all-targets --no-default-features --features "$preset" -- -D warnings
    done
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
    # vector-font no longer forces window, so without window alone
    # would pull it into this run set and its tests would import
    # the absent freetype.dll. Exclude it here; the clippy passes
    # below still compile it with window, and the Linux cpu set
    # keeps it headless because that runner installs libfreetype.
    runtime=$(without window vulkan-host vector-font)
    "$cargo" clippy --locked --all-targets --no-default-features -- -D warnings
    "$cargo" clippy --locked --all-targets --no-default-features --features "$runtime" -- -D warnings
    "$cargo" clippy --locked --all-targets --all-features -- -D warnings
    lint_example_sets
    lint_documented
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
cpu=$(without window vulkan-host)

check() {
    "$cargo" clippy --locked --all-targets "$@" -- -D warnings
    test --locked --release --all-targets "$@"
    test --locked --doc "$@"
}

check --no-default-features
check --no-default-features --features "$cpu"
check
check --all-features
lint_example_sets
lint_documented
# Fail-safe: window alone must really
# link the Vulkan loader and no GL library.
"$cargo" build --locked --release --no-default-features --features window --example panel
if command -v readelf >/dev/null 2>&1; then
    needed=$(readelf -d "$target_dir/release/examples/panel")
    grep -q 'libvulkan\.so' <<<"$needed" || { echo "window-only panel does not link libvulkan" >&2; exit 1; }
    ! grep -Eq 'libEGL|libGL|libOpenGL|opengl' <<<"$needed" || { echo "window-only panel linked a GL library" >&2; exit 1; }
fi
"$cargo" build --locked --release --no-default-features --features std --example vulkan
for mode in --no-default-features --all-features; do
    "$cargo" rustdoc --locked --lib "$mode" -- -D warnings -D missing-docs
done
./tools/package-smoke.sh
CARGO="$cargo" ./tools/portable-check.sh
