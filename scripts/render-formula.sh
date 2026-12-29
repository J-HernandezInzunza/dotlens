#!/bin/sh
# Prints the Homebrew formula for a release: `render-formula.sh <version> <dir>`, where <dir> holds
# each target's `dotlens-<version>-<target>.tar.gz.sha256`. Refuses a pre-release, a missing target
# or a checksum that isn't 64 hex characters, so the tap only ever gets a complete release.
set -eu
version=${1:?usage: render-formula.sh <version> <checksum dir>}
dir=${2:?usage: render-formula.sh <version> <checksum dir>}
template="$(cd "$(dirname "$0")/.." && pwd)/packaging/homebrew/dotlens.rb.in"

if ! printf '%s\n' "$version" | grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'; then
  echo "render-formula: not a release version: $version" >&2
  exit 1
fi

formula=$(sed "s/@VERSION@/$version/g" "$template")
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
  file="$dir/dotlens-$version-$target.tar.gz.sha256"
  if [ ! -f "$file" ]; then
    echo "render-formula: no checksum for $target ($file)" >&2
    exit 1
  fi
  sum=$(cut -d ' ' -f 1 < "$file")
  if ! printf '%s\n' "$sum" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "render-formula: not a SHA-256 for $target: $sum" >&2
    exit 1
  fi
  formula=$(printf '%s\n' "$formula" | sed "s/@SHA256_$target@/$sum/")
done

if printf '%s\n' "$formula" | grep -q '@[A-Z0-9_]*'; then
  echo "render-formula: the template has a placeholder this script doesn't fill" >&2
  exit 1
fi
printf '%s\n' "$formula"
