#!/usr/bin/env bash
# Failure cases for tools/shaders.sh, run in a scratch copy.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p "$scratch/tools" "$scratch/src/platform/vulkan" "$scratch/pristine"
cp "$root/tools/shaders.sh" "$scratch/tools/"
cp -a "$root/src/platform/vulkan/." "$scratch/src/platform/vulkan/"
cd "$scratch/src/platform/vulkan"
cp scene.vert scene_instanced.vert.spv texture.frag.spv shaders.manifest "$scratch/pristine/"

ok() { echo "ok - $1"; }
bad() { echo "not ok - $1" >&2; exit 1; }
expect_pass() { if "$scratch/tools/shaders.sh" --check >/dev/null 2>&1; then ok "$1"; else bad "$1"; fi; }
expect_fail() { if "$scratch/tools/shaders.sh" --check >/dev/null 2>&1; then bad "$1"; else ok "$1"; fi; }
regen() { "$scratch/tools/shaders.sh"; }
restore() { cp "$scratch/pristine/$1" "$1"; }

expect_pass "clean tree passes"

cp scene.vert.spv scene_instanced.vert.spv
expect_fail "valid but unrelated SPIR-V substituted for scene_instanced.vert"
restore scene_instanced.vert.spv

printf '\n// stale edit\n' >>scene.vert
expect_fail "edited source without regeneration is stale"
regen
expect_pass "regeneration after a source edit passes"
restore scene.vert
restore shaders.manifest
regen

rm texture.frag.spv
expect_fail "missing artifact fails"
restore texture.frag.spv

cp scene.vert.spv orphan.vert.spv
expect_fail "orphaned artifact fails"
rm orphan.vert.spv

cp scene.vert "added shader.vert"
expect_fail "new source with spaces has no artifact or manifest entry"
regen
expect_pass "regeneration discovers a shader name with spaces"
rm -- "added shader.vert" "added shader.vert.spv"
regen
expect_pass "removing the spaced shader and regenerating passes"

rm shaders.manifest
expect_fail "missing manifest fails"
regen
expect_pass "regeneration recreates the manifest"
