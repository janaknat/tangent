#!/usr/bin/env bash
# Renders Formula/tangent.rb from a release tag (e.g. v0.2.0) and SHA256SUMS.txt.
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <tag> <SHA256SUMS.txt>" >&2
    exit 1
fi

TAG="$1"
SUMS="$2"
VER="${TAG#v}"
REPO="${TANGENT_REPO:-janaknat/tangent}"

sha_for() {
    local file="$1"
    local sha
    sha=$(awk -v f="$file" '$2 == f { print $1; exit }' "$SUMS")
    if [ -z "$sha" ]; then
        echo "missing sha256 for $file in $SUMS" >&2
        exit 1
    fi
    printf '%s' "$sha"
}

SHA_MAC_ARM=$(sha_for "tangent-${TAG}-aarch64-apple-darwin.tar.gz")
SHA_MAC_X64=$(sha_for "tangent-${TAG}-x86_64-apple-darwin.tar.gz")
SHA_LIN_ARM=$(sha_for "tangent-${TAG}-aarch64-unknown-linux-musl.tar.gz")
SHA_LIN_X64=$(sha_for "tangent-${TAG}-x86_64-unknown-linux-musl.tar.gz")

cat <<EOF
class Tangent < Formula
  desc "Rust TUI for working with multiple agents in channels"
  homepage "https://github.com/${REPO}"
  version "${VER}"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://github.com/${REPO}/releases/download/${TAG}/tangent-${TAG}-aarch64-apple-darwin.tar.gz"
      sha256 "${SHA_MAC_ARM}"
    end
    on_intel do
      url "https://github.com/${REPO}/releases/download/${TAG}/tangent-${TAG}-x86_64-apple-darwin.tar.gz"
      sha256 "${SHA_MAC_X64}"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/${REPO}/releases/download/${TAG}/tangent-${TAG}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "${SHA_LIN_ARM}"
    end
    on_intel do
      url "https://github.com/${REPO}/releases/download/${TAG}/tangent-${TAG}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "${SHA_LIN_X64}"
    end
  end

  def install
    bin.install "tangent"
    doc.install "README.md"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/tangent --version")
  end
end
EOF
