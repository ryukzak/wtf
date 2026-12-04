#!/bin/sh
# Builds wtf for Linux and packs build/wtf-linux-<arch>.tar.gz, with its
# .sha256: the binary, a desktop entry and the icon, laid out as a prefix
# such as ~/.local.
set -eu

cd "$(dirname "$0")/.."

cargo build --release --locked -p wtf

target=${CARGO_TARGET_DIR:-target}
name=wtf-linux-$(uname -m)
dir=build/$name

rm -rf "$dir"
mkdir -p "$dir/bin" "$dir/share/applications" \
    "$dir/share/icons/hicolor/256x256/apps" "$dir/share/icons/hicolor/scalable/apps"
cp "$target/release/wtf" "$dir/bin/wtf"
strip "$dir/bin/wtf"
cp app/wtf.desktop "$dir/share/applications/dev.wtf.wtf.desktop"
cp app/icon/icon.png "$dir/share/icons/hicolor/256x256/apps/dev.wtf.wtf.png"
cp app/icon/icon.svg "$dir/share/icons/hicolor/scalable/apps/dev.wtf.wtf.svg"

tar -C build -czf "build/$name.tar.gz" "$name"
(cd build && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")

echo "Built build/$name.tar.gz"
