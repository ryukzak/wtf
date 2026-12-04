#!/bin/sh
# Writes the wtf formula in a tap checkout for a release: Linux only, from
# the release's prebuilt tarballs. macOS installs the wtf cask instead.
#
# Usage: scripts/bump-formula.sh <tap dir> <version> <x86_64 sha256> <aarch64 sha256>
set -eu

[ $# -eq 4 ] || {
    echo "Usage: scripts/bump-formula.sh <tap dir> <version> <x86_64 sha256> <aarch64 sha256>" >&2
    exit 1
}
mkdir -p "$1/Formula"

cat >"$1/Formula/wtf.rb" <<EOF
# Linux only: macOS installs the wtf cask. Written by wtf's scripts/bump-formula.sh.
class Wtf < Formula
  desc "Git client for reviewing what AI agents did"
  homepage "https://github.com/ryukzak/wtf"
  version "$2"
  license "BSD-3-Clause"

  on_intel do
    url "https://github.com/ryukzak/wtf/releases/download/v#{version}/wtf-linux-x86_64.tar.gz"
    sha256 "$3"
  end

  on_arm do
    url "https://github.com/ryukzak/wtf/releases/download/v#{version}/wtf-linux-aarch64.tar.gz"
    sha256 "$4"
  end

  depends_on :linux
  # wtf asks git for merges that need git 2.40.
  depends_on "git"

  def install
    bin.install "bin/wtf"
    share.install Dir["share/*"]
  end

  test do
    assert_path_exists bin/"wtf"
  end
end
EOF
echo "wtf formula is $2"
