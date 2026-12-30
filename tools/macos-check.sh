#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export RISCO_SMOKE_FRAMES=60
target=$(cargo metadata --no-deps --format-version=1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
mkdir -p "$target"
tmp=$(mktemp -d "$target/macos.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
run() {
    python3 - "$1" <<'PY'
import os, subprocess, sys
result = subprocess.run([sys.argv[1]], stdout=subprocess.PIPE, text=True, timeout=45, check=True)
print(result.stdout, end="")
if "smoke ok frames=" + os.environ["RISCO_SMOKE_FRAMES"] + " " not in result.stdout:
    sys.exit("missing frame count")
if os.environ.get("RISCO_VERIFY_WINDOW") and "AppKit scaling, visibility and menu checks passed" not in result.stdout:
    sys.exit("missing AppKit window checks")
PY
}
for mode in soft metal; do
    cargo build --locked --release --features "$mode,input" --example panel --example prism --example editor
    wc -c "$target"/release/examples/{panel,prism,editor}
    RUSTFLAGS="${RUSTFLAGS:-} --cfg risco_smoke" cargo build --locked --release --features "$mode,input" --example panel --example prism --example editor
    if [[ $mode == metal ]]; then
        status=0
        swift -e 'import Metal; import Darwin; exit(MTLCreateSystemDefaultDevice() == nil ? 2 : 0)' || status=$?
        if [[ $status == 2 ]]; then
            echo '::warning::Metal unavailable. Runtime checks skipped on this runner.'
            continue
        elif [[ $status != 0 ]]; then
            exit "$status"
        fi
    fi
    if [[ $mode == metal ]]; then export MTL_DEBUG_LAYER=1; fi
    for example in panel prism editor; do
        run "$target/release/examples/$example"
    done
    RISCO_UNLOCKED=1 run "$target/release/examples/prism"
    if [[ $mode == metal ]]; then
        RUSTFLAGS="${RUSTFLAGS:-} --cfg risco_smoke" cargo build --locked --release --features metal,soft,mesh3d,font-atlas,ime,soft-present --example panel
        RISCO_VERIFY_WINDOW=1 RISCO_COMPARE_PIXELS=1 run "$target/release/examples/panel"
    fi
    if [[ $mode == soft ]]; then
        tools/macos-bundle.sh "$target/release/examples/panel" "$tmp/Panel.app" org.risco.panel 1.0.0
        run "$tmp/Panel.app/Contents/MacOS/launch"
        RUSTFLAGS="${RUSTFLAGS:-} --cfg risco_smoke" cargo build --locked --release --features soft,ime --example panel
        RISCO_VERIFY_WINDOW=1 run "$target/release/examples/panel"
    fi
done
