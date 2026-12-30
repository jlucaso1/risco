#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-cargo}

read -r name version edition cpu < <(
    "$cargo" metadata --locked --no-deps --format-version 1 |
        jq -er -L tools 'include "features"; .packages[0] |
            [(.name), (.version), (.edition), (without(["window"]))] | @tsv' |
        tr '\t' ' ')

archive=${1:-"target/package/$name-$version.crate"}
[[ $# -gt 0 ]] || "$cargo" package --offline --locked --all-features
test -r "$archive"
prefix="$name-$version"
listing=$(tar -tzf "$archive")
grep -qxF "$prefix/src/lib.rs" <<<"$listing"

scratch=$(mktemp -d "target/package-smoke.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
tar -xzf "$archive" -C "$scratch"
mkdir -p "$scratch/consumer/src"
cp rust-toolchain.toml "$scratch/consumer/"
features=""
[[ -z $cpu ]] || features=", features = [\"${cpu//,/\", \"}\"]"
cat >"$scratch/consumer/Cargo.toml" <<EOF
[package]
name = "package-smoke"
edition = "$edition"
version = "0.0.0"
publish = false
[dependencies]
$name = { path = "../$prefix", default-features = false$features }
EOF
cat >"$scratch/consumer/src/main.rs" <<'RS'
use risco::{Batch, DrawResult, Offscreen, Rect};
fn main() -> DrawResult {
    let mut batch = Batch::default();
    batch.canvas().rect(Rect::new(0., 0., 8., 8.), [255, 0, 0, 128])?;
    let mut target = Offscreen::new(8, 8)?;
    target.draw_batch(&batch);
    assert_eq!(target.pixel(0, 0), Some([128, 0, 0, 128]));
    Ok(())
}
RS

(cd "$scratch/consumer" && CARGO_NET_OFFLINE=true "$cargo" build --offline --release --quiet)
binary="$scratch/consumer/target/release/package-smoke"
[[ -x $binary ]] || { echo "package smoke binary missing: $binary" >&2; exit 1; }
"$binary"

deps=""
if command -v ldd >/dev/null 2>&1; then
    deps=$(ldd "$binary")
elif command -v readelf >/dev/null 2>&1; then
    deps=$(readelf -d "$binary")
fi
if grep -Eiq 'vulkan|wayland|libEGL|libGL|libOpenGL|opengl|freetype' <<<"$deps"; then
    echo "package smoke linked native graphics or font libraries" >&2
    exit 1
fi
echo "package smoke ok (features=$cpu)"
