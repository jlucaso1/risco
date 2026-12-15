#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-gnu
out=target/compact
case "${1:-opengl}" in
    opengl) features=wayland ;;
    vulkan) features=vulkan; out="$out/vulkan" ;;
    *) echo "Usage: $0 [opengl|vulkan]" >&2; exit 2 ;;
esac
mkdir -p "$out"

for example in panel prism; do
    forge +nightly-2026-11-13 rustc --locked --release --no-llvm-fallback \
        --target "$target" --features "$features" --example "$example" \
        -Zbuild-std=std,panic_unwind,panic_abort \
        -Zbuild-std-features=backtrace,panic-unwind,backtrace-trace-only \
        --config 'profile.release.package."*".opt-level="z"' \
        --config profile.release.strip=false --config profile.release.debug=1 \
        -- -C link-arg=-Wl,--exclude-libs,ALL

    elf="target/$target/release/examples/$example"
    llvm-objcopy --only-keep-debug "$elf" "$out/$example.debug"
    llvm-objcopy --strip-all --add-gnu-debuglink="$out/$example.debug" "$elf" "$out/$example"
    stat -c '%n %s bytes' "$out/$example"
done
