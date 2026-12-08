#!/usr/bin/env bash
# Compile standalone `weft` binaries with Bun and package each as
# <out-dir>/weft-<version>-<os>-<arch>.tar.gz. Run from anywhere after `pnpm install`.
#
# Usage: build-binaries.sh <version> <out-dir> [platform...]
# Platforms default to every one the Homebrew formula serves.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <version> <out-dir> [platform...]" >&2
  exit 2
fi

version="$1"
out_dir="$2"
shift 2
platforms=("$@")
if [ "${#platforms[@]}" -eq 0 ]; then
  platforms=(darwin-arm64 darwin-x64 linux-x64 linux-arm64)
fi

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

for platform in "${platforms[@]}"; do
  # Bun's default x64 runtime needs AVX2; the baseline build runs on any x64 CPU.
  case "$platform" in
    *-x64) bun_target="bun-$platform-baseline" ;;
    *) bun_target="bun-$platform" ;;
  esac

  stage="$(mktemp -d)"
  bun build --compile --target="$bun_target" \
    "$repo_root/packages/cli/src/index.ts" --outfile "$stage/weft"
  tar -czf "$out_dir/weft-$version-$platform.tar.gz" -C "$stage" weft
  rm -rf "$stage"
  echo "built $out_dir/weft-$version-$platform.tar.gz"
done
