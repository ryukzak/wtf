#!/bin/sh
# Packs build/wtf.app, as scripts/build.sh makes it, into
# build/wtf-macos-<arch>.dmg: the app beside a link to /Applications to drag
# it onto.
set -eu

cd "$(dirname "$0")/.."

[ -d build/wtf.app ] || {
    echo "No build/wtf.app; run scripts/build.sh first." >&2
    exit 1
}

dmg=build/wtf-macos-$(uname -m).dmg
stage=build/dmg
rm -rf "$stage" "$dmg"
mkdir -p "$stage"
ditto build/wtf.app "$stage/wtf.app"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname wtf -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
rm -rf "$stage"

echo "Built $dmg"
