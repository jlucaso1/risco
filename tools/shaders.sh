#!/usr/bin/env bash
# Validate or regenerate the checked-in Vulkan shaders.
#
# shaders.manifest is a sorted sha256sum listing of every GLSL source
# and its checked-in SPIR-V artifact. --check diffs a fresh listing
# against it, so swapped, stale, missing, and orphaned files fail. It
# also validates a fresh compilation, but never compares that byte for
# byte with the checked-in artifact, because glslc versions differ.
set -euo pipefail
cd "$(dirname "$0")/../src/platform/vulkan"
manifest=shaders.manifest

fail() { echo "shaders.sh: error: $*" >&2; exit 1; }

if [[ $# == 1 && $1 == --check ]]; then check_only=1
elif [[ $# == 0 ]]; then check_only=0
else echo "Usage: $0 [--check]" >&2; exit 2; fi

for tool in glslc spirv-val sha256sum comm diff sort; do
    command -v "$tool" >/dev/null 2>&1 || fail "required tool not found: $tool"
done

shopt -s nullglob
sources=(*.vert *.frag *.comp *.geom *.tesc *.tese)
[[ ${#sources[@]} -gt 0 ]] || fail "no shader sources found"
for shader in "${sources[@]}"; do
    case $shader in *$'\n'* | *$'\r'*) fail "unsupported shader name: $shader" ;; esac
done
mapfile -t sources < <(printf '%s\n' "${sources[@]}" | LC_ALL=C sort)

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT

# Every artifact needs a source. Regeneration may create a missing
# artifact, so only --check rejects those.
printf '%s.spv\n' "${sources[@]}" | LC_ALL=C sort >"$stage/expected"
artifacts=(*.spv)
if [[ ${#artifacts[@]} -gt 0 ]]; then
    printf '%s\n' "${artifacts[@]}" | LC_ALL=C sort >"$stage/actual"
else
    : >"$stage/actual"
fi
orphans=$(LC_ALL=C comm -13 "$stage/expected" "$stage/actual")
if [[ -n $orphans ]]; then printf '%s\n' "orphaned artifacts with no GLSL source:" "$orphans" >&2; exit 1; fi
if [[ $check_only == 1 ]]; then
    missing=$(LC_ALL=C comm -23 "$stage/expected" "$stage/actual")
    if [[ -n $missing ]]; then printf '%s\n' "missing artifacts for GLSL sources:" "$missing" >&2; exit 1; fi
fi

# Compile and validate into staging first, so a failure leaves the
# checked-in artifacts and manifest untouched.
for shader in "${sources[@]}"; do
    glslc -O --target-env=vulkan1.0 "./$shader" -o "$stage/$shader.spv"
    spirv-val --target-env vulkan1.0 "$stage/$shader.spv"
done

# Sorted listing of sources and artifacts. Staged artifacts are hashed
# under the same basenames they will have when published.
names=()
for shader in "${sources[@]}"; do names+=("$shader" "$shader.spv"); done
mapfile -t names < <(printf '%s\n' "${names[@]}" | LC_ALL=C sort)
listing() {
    local dir=$1 name
    for name in "${names[@]}"; do
        case $name in
            *.spv) (cd "$dir" && sha256sum -- "$name") ;;
            *) sha256sum -- "$name" ;;
        esac
    done
}

if [[ $check_only == 1 ]]; then
    [[ -f $manifest ]] || fail "missing $manifest; run ./tools/shaders.sh"
    for shader in "${sources[@]}"; do spirv-val --target-env vulkan1.0 "./$shader.spv"; done
    listing . >"$stage/listing"
    diff -u -- "$manifest" "$stage/listing" || fail "sources or artifacts differ from $manifest (swapped or stale); run ./tools/shaders.sh"
else
    listing "$stage" >"$stage/$manifest"
    for shader in "${sources[@]}"; do cp -- "$stage/$shader.spv" "$shader.spv"; done
    cp -- "$stage/$manifest" "$manifest"
fi
