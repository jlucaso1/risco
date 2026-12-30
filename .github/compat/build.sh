#!/usr/bin/env bash
# Build the pinned external consumer against the checkout under test.
set -euo pipefail
repo=$PWD
cd "$1"
cp "$repo/.github/compat/metal.rs" src/metal.rs
python3 - "$repo" <<'PY'
import json, pathlib, sys
manifest = pathlib.Path("Cargo.toml")
lines = manifest.read_text().splitlines()
dep = next(i for i, line in enumerate(lines) if line.startswith("risco = "))
lines[dep] = 'risco = { path = ' + json.dumps(sys.argv[1]) + ', default-features = false }'
lines.insert(lines.index('[features]') + 1, 'portable = ["gpu", "risco/metal-host"]')
manifest.write_text('\n'.join(lines) + '\n')
main = pathlib.Path('src/main.rs')
src = main.read_text()
i = src.index('    let options = WindowOptions')
main.write_text(src[:i] + '''    #[cfg(feature="portable")]
    if os == cosmo::os::Os::MacOs {return metal::run();}
''' + src[i:] + '\n#[cfg(feature="portable")]\nmod metal;\n')
PY
mkdir -p binaries
# The pinned tool emits the old LLVM data layout and x86 pre-link
# arguments for both architectures. Match the current Rust target and
# reserve the host platform register and the runtime TLS register.
spec=targets/aarch64-unknown-linux-cosmo.json
layout=$(rustc -Zunstable-options --target aarch64-unknown-linux-musl --print target-spec-json | jq -er '."data-layout"')
jq --arg layout "$layout" '."data-layout"=$layout |
    .features="+v8a,+neon,+reserve-x18,+reserve-x28" |
    ."pre-link-args".gcc=["-static"]' "$spec" > "$spec.tmp"
mv "$spec.tmp" "$spec"
tools=$HOME/.cache/cosmo-rs/cosmocc-4.0.2/bin
for variant in cpu portable; do
    args=()
    if [[ $variant == portable ]]; then args=(--features portable); fi
    cargo cosmo build --fat "${args[@]}"
    # The Apple silicon loader supplies the native dynamic library calls.
    sh "$tools/apelink" -l "$tools/ape-x86_64.elf" -l "$tools/ape-aarch64.elf" \
        -M "$tools/ape-m1.c" -o "binaries/$variant.com" \
        target/{x86_64,aarch64}-unknown-linux-cosmo/release/cosmo-gui-example.com.dbg
done
wc -c binaries/*.com
