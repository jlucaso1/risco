#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../src/platform/vulkan"

out=.
if [[ $# == 1 && $1 == --check ]]; then
    out=$(mktemp -d)
    trap 'rm -rf -- "$out"' EXIT
elif [[ $# != 0 ]]; then
    echo "Usage: $0 [--check]" >&2
    exit 2
fi

for shader in scene.vert scene.frag scene_instanced.vert texture.vert texture.frag; do
    # Compiler versions can emit different valid SPIR-V for the same GLSL.
    if [[ $out != . ]]; then
        spirv-val --target-env vulkan1.0 "$shader.spv"
    fi
    glslc -O --target-env=vulkan1.0 "$shader" -o "$out/$shader.spv"
    spirv-val --target-env vulkan1.0 "$out/$shader.spv"
done
