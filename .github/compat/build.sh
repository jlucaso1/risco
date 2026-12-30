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
for variant in cpu gpu portable; do
    args=()
    if [[ $variant != cpu ]]; then args=(--features "$variant"); fi
    cargo cosmo build "${args[@]}"
    cp target/cosmo/cosmo-gui-example.com "binaries/$variant.com"
done
wc -c binaries/*.com
