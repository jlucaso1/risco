#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../src/linux/vulkan"
for shader in scene.vert scene.frag texture.vert texture.frag; do
    glslc -O --target-env=vulkan1.0 "$shader" -o "$shader.spv"
    spirv-val --target-env vulkan1.0 "$shader.spv"
done
