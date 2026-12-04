#!/bin/sh
# Installs the latest wtf release on Linux into ~/.local, or $PREFIX:
#
#   curl -fsSL https://raw.githubusercontent.com/ryukzak/wtf/master/scripts/install-linux.sh | sh
#
# WTF_VERSION=0.0.8 picks a release. Run it again to update.
set -eu

repo=ryukzak/wtf
prefix=${PREFIX:-$HOME/.local}

die() {
    echo "$*" >&2
    exit 1
}

[ "$(uname -s)" = Linux ] ||
    die "This installs wtf on Linux; on macOS: brew install --cask ryukzak/tap/wtf"

arch=$(uname -m)
case $arch in
x86_64 | aarch64) ;;
arm64) arch=aarch64 ;;
*) die "No wtf build for $arch." ;;
esac
name=wtf-linux-$arch

case ${WTF_VERSION:-latest} in
latest) base=https://github.com/$repo/releases/latest/download ;;
*) base=https://github.com/$repo/releases/download/v${WTF_VERSION#v} ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $base/$name.tar.gz"
curl -fsSL "$base/$name.tar.gz" -o "$tmp/$name.tar.gz"
curl -fsSL "$base/$name.tar.gz.sha256" -o "$tmp/$name.tar.gz.sha256"
(cd "$tmp" && sha256sum -c --quiet "$name.tar.gz.sha256") || die "Checksum does not match."
tar -C "$tmp" -xzf "$tmp/$name.tar.gz"

mkdir -p "$prefix/bin" "$prefix/share"
install -m 755 "$tmp/$name/bin/wtf" "$prefix/bin/wtf"
cp -R "$tmp/$name/share/." "$prefix/share/"
# The desktop session may not have $prefix/bin on its PATH.
sed -i "s|^Exec=wtf |Exec=$prefix/bin/wtf |" "$prefix/share/applications/dev.wtf.wtf.desktop"
if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$prefix/share/applications" || true
fi
echo "Installed $prefix/bin/wtf"

case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) echo "Add $prefix/bin to your PATH to run wtf from a terminal." ;;
esac

# wtf asks git for merges that need git 2.40.
version=$(git --version 2>/dev/null | sed -n 's/^git version \([0-9]*\.[0-9]*\).*/\1/p')
if [ -z "$version" ]; then
    echo "wtf needs git 2.40 or newer; install git."
elif [ "${version%%.*}" -lt 2 ] || { [ "${version%%.*}" -eq 2 ] && [ "${version#*.}" -lt 40 ]; }; then
    echo "wtf needs git 2.40 or newer; this git is $version."
fi
