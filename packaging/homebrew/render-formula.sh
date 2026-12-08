#!/usr/bin/env bash
# Render the Homebrew formula for a release to stdout, from the tarballs that
# build-binaries.sh produced (the sha256s are computed from those files).
#
# Usage: render-formula.sh <version> <base-url> <dist-dir>
#   base-url: where the tarballs are downloadable, e.g.
#     https://github.com/michaelfromyeg/weft/releases/download/v2.0.0
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <version> <base-url> <dist-dir>" >&2
  exit 2
fi

version="$1"
base_url="${2%/}"
dist_dir="$3"
template="$(dirname "$0")/weft.rb.template"

sha256_of() {
  local file="$dist_dir/weft-$version-$1.tar.gz"
  if [ ! -f "$file" ]; then
    echo "missing $file" >&2
    exit 1
  fi
  if command -v sha256sum > /dev/null; then
    sha256sum "$file" | cut -d' ' -f1
  else
    shasum -a 256 "$file" | cut -d' ' -f1
  fi
}

darwin_arm64="$(sha256_of darwin-arm64)"
darwin_x64="$(sha256_of darwin-x64)"
linux_arm64="$(sha256_of linux-arm64)"
linux_x64="$(sha256_of linux-x64)"

sed \
  -e "s|@VERSION@|$version|g" \
  -e "s|@BASE_URL@|$base_url|g" \
  -e "s|@SHA256_DARWIN_ARM64@|$darwin_arm64|g" \
  -e "s|@SHA256_DARWIN_X64@|$darwin_x64|g" \
  -e "s|@SHA256_LINUX_ARM64@|$linux_arm64|g" \
  -e "s|@SHA256_LINUX_X64@|$linux_x64|g" \
  "$template"
