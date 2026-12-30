#!/usr/bin/env bash
set -euo pipefail
if [[ $# -lt 4 || $# -gt 5 ]]; then
    echo "usage: $0 EXECUTABLE OUTPUT.app BUNDLE_ID VERSION [ICON.icns]" >&2
    exit 2
fi
exe=$1
out=$2
id=$3
version=$4
name=$(basename "$out" .app)
[[ -f $exe && -x $exe && $out == *.app && ! -e $out && ! -L $out && -n $name ]] || exit 2
[[ $id =~ ^[[:alnum:]-]+(\.[[:alnum:]-]+)+$ && $version =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || exit 2
[[ $# == 4 || ( $5 == *.icns && -f $5 ) ]] || exit 2
dir=$(mktemp -d "$(dirname "$out")/.bundle.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
app="$dir/$name.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$exe" "$app/Contents/MacOS/launch"
plist="$app/Contents/Info.plist"
plutil -create xml1 "$plist"
put() { plutil -insert "$1" -string "$2" "$plist"; }
put CFBundleExecutable launch
put CFBundleIdentifier "$id"
put CFBundleDisplayName "$name"
put CFBundleName "$name"
put CFBundlePackageType APPL
put CFBundleShortVersionString "$version"
put CFBundleVersion "$version"
put LSMinimumSystemVersion 12.0
put LSApplicationCategoryType public.app-category.graphics-design
plutil -insert NSHighResolutionCapable -bool YES "$plist"
if [[ $# == 5 ]]; then
    cp "$5" "$app/Contents/Resources/AppIcon.icns"
    put CFBundleIconFile AppIcon.icns
fi
plutil -lint "$plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
mv "$app" "$out"
