#!/usr/bin/env bash
# Separate graphics validation, not run by tools/ci.sh. Runs the ignored
# platform::checks under an isolated headless compositor: no host display,
# audio server or input, and no Vulkan validation layer unless the caller
# requests one for the child only (VK_INSTANCE_LAYERS etc. in the env).
# Usage: tools/graphics.sh [gl-basic|vk-basic|gl-extended|vk-extended ...]
# Env: RISCO_GRAPHICS_TIMEOUT (seconds, default 120),
#      RISCO_GRAPHICS_DISPLAY (compositor command, default gamescope headless)
set -euo pipefail
ulimit -c 0
cd "$(dirname "$0")/.."
cargo=${CARGO:-forge}
timeout_s=${RISCO_GRAPHICS_TIMEOUT:-120}
if [[ ! $timeout_s =~ ^[0-9]+$ ]] || (( 10#$timeout_s == 0 )); then
    echo "RISCO_GRAPHICS_TIMEOUT must be a positive integer" >&2
    exit 2
fi

metadata=$("$cargo" metadata --locked --no-deps --format-version 1)
without() {
    jq -er -L tools 'include "features"; .packages[0] | without($ARGS.positional)' \
        --args "$@" <<<"$metadata" | tr -d '\r'
}
labels=(gl-basic vk-basic gl-extended vk-extended)
[[ $# -eq 0 ]] || labels=("$@")
for label in "${labels[@]}"; do
    case $label in gl-basic|vk-basic|gl-extended|vk-extended) ;;
        *) echo "Usage: $0 [gl-basic vk-basic gl-extended vk-extended]" >&2; exit 2;; esac
done

display_cmd=(gamescope --backend headless --expose-wayland -w 800 -h 520 -W 800 -H 520 -r 60 --)
if [[ -n ${RISCO_GRAPHICS_DISPLAY:-} ]]; then
    read -ra display_cmd <<<"$RISCO_GRAPHICS_DISPLAY"
elif ! command -v gamescope >/dev/null 2>&1; then
    echo "no headless compositor: install gamescope or set RISCO_GRAPHICS_DISPLAY" >&2
    exit 1
fi

# Validation-layer variables belong to the child test, not the compositor.
layer_env=()
for var in VK_LAYER_PATH VK_INSTANCE_LAYERS VK_LAYER_VALIDATE_SYNC VK_LOADER_DEBUG VK_DRIVER_FILES; do
    [[ -z ${!var+x} ]] || layer_env+=("$var=${!var}")
done
layer_requested=${VK_INSTANCE_LAYERS:-}
# Loader evidence is automatic when the Khronos layer is requested for a
# child; an explicit VK_LOADER_DEBUG from the caller still wins.
if [[ $layer_requested == *VK_LAYER_KHRONOS_validation* && -z ${VK_LOADER_DEBUG+x} ]]; then
    layer_env+=("VK_LOADER_DEBUG=layer")
fi

# XDG_RUNTIME_DIR must be absolute and short enough for Unix sockets.
runtime=$(mktemp -d "${TMPDIR:-/tmp}/risco-graphics.XXXXXXXX")
(( ${#runtime} <= 60 )) || { rm -rf -- "$runtime"; runtime=$(mktemp -d /tmp/risco-graphics.XXXXXXXX); }
chmod 700 "$runtime"
trap 'rm -rf -- "$runtime"' EXIT
mkdir -p target/graphics

for label in "${labels[@]}"; do
    case $label in
        gl-basic) extra=();;
        vk-basic) extra=(--no-default-features --features vulkan);;
        gl-extended) extra=(--no-default-features --features "$(without vulkan vulkan-probe)");;
        vk-extended) extra=(--no-default-features --features "$(without vulkan-probe)");;
    esac
    log="target/graphics/$label.log"
    status_file="$runtime/status"
    rm -f "$status_file"
    echo "graphics $label"
    set +e
    # shellcheck disable=SC2016
    timeout --kill-after=10s "${timeout_s}s" \
        env -u DISPLAY -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
            -u PULSE_SERVER -u PIPEWIRE_REMOTE -u PIPEWIRE_SOCKET \
            -u VK_LAYER_PATH -u VK_INSTANCE_LAYERS -u VK_LAYER_VALIDATE_SYNC \
            -u VK_LOADER_DEBUG -u VK_DRIVER_FILES \
            XDG_RUNTIME_DIR="$runtime" GRAPHICS_STATUS="$status_file" \
            "${display_cmd[@]}" \
            bash -c 's=0; "$@" || s=$?; printf %s "$s" >"$GRAPHICS_STATUS"; exit "$s"' _ \
            env -u PULSE_SERVER -u PIPEWIRE_REMOTE -u PIPEWIRE_SOCKET \
                DISABLE_GAMESCOPE_WSI=1 ${layer_env[@]+"${layer_env[@]}"} \
                "$cargo" test --locked --release --lib ${extra[@]+"${extra[@]}"} -- \
                platform::checks --ignored --nocapture --test-threads=1 \
            >"$log" 2>&1 </dev/null
    status=$?
    set -e

    child_status=$(cat "$status_file" 2>/dev/null || echo missing)
    passed=$(sed -nE 's/^test result: ok\. ([1-9][0-9]*) passed; 0 failed;.*/\1/p' "$log" | tail -1)
    fail() { echo "graphics $label: $1" >&2; tail -30 "$log" >&2; exit 1; }
    [[ $status != 124 && $status != 137 ]] || fail "timeout after ${timeout_s}s"
    grep -q 'FAILED' "$log" && fail "test failure reported"
    [[ -n $passed ]] || fail "no anchored ok summary (child status=$child_status, compositor status=$status)"
    [[ $child_status != missing ]] || fail "child never ran (compositor succeeded without tests)"
    [[ $child_status == 0 ]] || fail "child exit $child_status despite printed summary"
    [[ $status == 0 ]] || fail "compositor exit $status despite child success"
    ! grep -Eq 'Validation Error|VUID-' "$log" || fail "Vulkan validation errors reported"
    # Only Khronos validation on vk-* configs counts, and only actual
    # device insertion (not manifest discovery) proves it was active.
    if [[ $label == vk-* && $layer_requested == *VK_LAYER_KHRONOS_validation* ]]; then
        grep -Fq 'Inserted device layer "VK_LAYER_KHRONOS_validation"' "$log" \
            || fail "validation layer requested but not inserted into a device"
    fi
    echo "graphics $label: $passed passed"
done
echo "graphics validation ok (${labels[*]})"
