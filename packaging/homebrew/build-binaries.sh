#!/usr/bin/env bash
# Build release `weft` binaries and package each as
# <out-dir>/weft-<version>-<os>-<arch>.tar.gz. Linux builds are static (musl), so
# they run on any distribution. Each platform builds on a runner of its OS.
#
# Usage: build-binaries.sh <version> <out-dir> <platform...>
# Platforms: darwin-arm64 darwin-x64 linux-x64 linux-arm64
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: $0 <version> <out-dir> <platform...>" >&2
  exit 2
fi

version="$1"
out_dir="$2"
shift 2

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

for platform in "$@"; do
  case "$platform" in
    darwin-arm64) target=aarch64-apple-darwin ;;
    darwin-x64) target=x86_64-apple-darwin ;;
    linux-x64) target=x86_64-unknown-linux-musl ;;
    linux-arm64) target=aarch64-unknown-linux-musl ;;
    *)
      echo "unknown platform $platform" >&2
      exit 2
      ;;
  esac
  rustup target add "$target"
  cargo build --release --locked -p weft --target "$target" --manifest-path "$repo_root/Cargo.toml"
  tar -czf "$out_dir/weft-$version-$platform.tar.gz" -C "$repo_root/target/$target/release" weft
  echo "built $out_dir/weft-$version-$platform.tar.gz"
done
